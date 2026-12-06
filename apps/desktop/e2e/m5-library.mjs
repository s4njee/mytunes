import { copyFileSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";

const fixture = fileURLToPath(new URL("../../../fixtures/audio/smoke.wav", import.meta.url));
const firstSong = "00000000-0000-4000-8000-000000000011";
const fixtureHash = Buffer.from(
  "80733621f90346239b9f8f2cfca901933616ad095c68ff0a6029ab7e1f54cf0f",
  "hex",
);

function seed(dbPath) {
  const db = new DatabaseSync(dbPath);
  try {
    db.exec("PRAGMA busy_timeout=5000; PRAGMA trusted_schema=ON");
    if (db.prepare("SELECT count(*) AS total FROM tracks").get().total !== 0)
      throw new Error("M5 visual checks require a disposable library");
    // The bare SQLite connection lacks MyTunes' registered collations. This
    // disposable UI fixture does not measure indexed catalog performance.
    for (const { name } of db
      .prepare(
        "SELECT name FROM sqlite_master WHERE type='index' AND substr(name, 1, 12)='tracks_sort_'",
      )
      .all()) {
      if (!/^tracks_sort_[a-z_]+$/u.test(name)) throw new Error("Unexpected test index name");
      db.exec(`DROP INDEX ${name}`);
    }
    const insert = db.prepare(`INSERT INTO tracks (id, file_path, title, artist, album,
      codec, duration_ms, bitrate, sample_rate, size_bytes, missing, file_hash)
      VALUES (?, ?, ?, 'Sample artist', ?, 'wav', 250, 705, 44100, 22094, ?, ?)`);
    for (const [slot, title, album] of [
      [1, "First Light", "Coastal Radio"],
      [2, "Blue Hour", "Coastal Radio"],
      [3, "Moved Song", "Still Roads"],
    ]) {
      const path = join(dirname(dbPath), `m5-${slot}.wav`);
      if (slot !== 3) copyFileSync(fixture, path);
      insert.run(
        `00000000-0000-4000-8000-00000000001${slot}`,
        path,
        title,
        album,
        slot === 3 ? 1 : 0,
        slot === 3 ? null : fixtureHash,
      );
    }
  } finally {
    db.close();
  }
}

export async function checkM5Library({ dbPath, sessionPath: s, wd, find, settings }) {
  seed(dbPath);
  // Notify the running catalog that the disposable SQLite fixture changed.
  const published = await wd("POST", `${s}/execute/async`, {
    script: `const [id, done] = arguments;
      window.__TAURI_INTERNALS__.invoke('track_set_checked', { id, checked: true })
        .then(() => done(true), error => done(error));`,
    args: [firstSong],
  });
  if (published !== true)
    throw new Error(`Could not publish the seeded Music: ${JSON.stringify(published)}`);
  const capture = process.env.MYTUNES_E2E_SCREENSHOTS;
  if (capture) mkdirSync(capture, { recursive: true });
  const click = async (selector) => wd("POST", `${s}/element/${await find(selector)}/click`, {});
  const exec = (script, ...args) => wd("POST", `${s}/execute/sync`, { script, args });
  const screenshot = async (name) => {
    if (capture)
      writeFileSync(resolve(capture, `${name}.png`), await wd("GET", `${s}/screenshot`), "base64");
  };
  for (const theme of ["light", "dark"]) {
    const saved = await wd("POST", `${s}/execute/async`, {
      script: `const [settings, done] = arguments;
        window.__TAURI_INTERNALS__.invoke('window_settings_save', { settings }).then((result) => done(result.theme), () => done('error'));`,
      args: [{ ...settings, theme }],
    });
    if (saved !== theme) throw new Error(`M5 could not set the ${theme} theme`);
    await wd("POST", `${s}/refresh`, {});
    try {
      await find(`html[data-theme="${theme}"] .track-table .missing-track-mark`);
    } catch (error) {
      const details = await wd("POST", `${s}/execute/async`, {
        script: `const done = arguments[arguments.length - 1];
          const theme = document.documentElement.dataset.theme;
          const main = document.querySelector('main')?.textContent;
          const invoke = window.__TAURI_INTERNALS__.invoke;
          invoke('view_open', {spec:{}}).then(view =>
            invoke('view_rows', {viewId:view.view_id, offset:0, limit:10})
          ).then(rows => done({theme, main, rows}), ipcError => done({theme, main, ipcError}));`,
        args: [],
      });
      throw new Error(`The seeded Music view did not open: ${JSON.stringify(details)}`, {
        cause: error,
      });
    }
    await exec(
      `document.querySelector('.missing-track-mark').dispatchEvent(new MouseEvent('dblclick', {bubbles:true}));`,
    );
    await find("dialog[open] #missing-heading");
    await screenshot(`missing-${theme}`);
    await click('dialog[open] #missing-heading ~ form button[type="button"]');

    await exec(
      `Array.from(document.querySelectorAll('.track-name')).find((button) => button.textContent.includes('First Light')).click();`,
    );
    await find('.track-table tr[aria-selected="true"]');
    await exec(
      `Array.from(document.querySelectorAll('.track-name')).find((button) => button.textContent.includes('Blue Hour')).dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }));`,
    );
    await find('.track-table tr[aria-selected="true"] ~ tr[aria-selected="true"]');
    await exec(
      `document.dispatchEvent(new KeyboardEvent('keydown', {key:'i', ctrlKey:true, bubbles:true}));`,
    );
    await find("dialog.get-info[open]");
    await click("#info-tab-Info");
    await find('#info-panel-Info:not([hidden]) input[placeholder="Mixed"][name="title"]');
    await screenshot(`get-info-${theme}`);
    await click('dialog.get-info[open] form > .info-actions button[type="button"]');

    await click('summary[aria-label="Preferences"]');
    const preferencesFit = await exec(`
      const bounds = document.querySelector('.appearance[open] .appearance-options').getBoundingClientRect();
      return bounds.top >= 0 && bounds.bottom <= window.innerHeight;
    `);
    if (!preferencesFit) throw new Error("The Preferences menu extends outside the window");
    await exec(
      `Array.from(document.querySelectorAll('.appearance-options button')).find((button) => button.textContent.trim() === 'View as Albums').click();`,
    );
    await find(".album-grid button.album-card");
    if (
      (await exec(`return document.querySelectorAll('.album-grid button.album-card').length`)) !== 2
    )
      throw new Error("The album grid did not group the fixture releases");
    await click('summary[aria-label="Preferences"]');
    await screenshot(`albums-${theme}`);

    await click(".source-device .source-button");
    await find(".sync-music fieldset input");
    await exec(
      `Array.from(document.querySelectorAll('.sync-music label')).find((label) => label.textContent.trim() === 'Manually manage music').querySelector('input').click();`,
    );
    await find('[aria-label="Music on this phone"]');
    if (theme === "light") {
      await click('summary[aria-label="Preferences"]');
      await exec(
        `Array.from(document.querySelectorAll('.appearance-options button')).find((button) => button.textContent.trim() === 'View as Songs').click();`,
      );
      await click(".appearance[open] > summary");
      const dropped = await wd("POST", `${s}/execute/async`, {
        script: `const done = arguments[arguments.length - 1];
          let attempts = 60;
          const drag = () => {
            const row = document.querySelector('.track-table tr[draggable="true"]:has(input[aria-label="Sync First Light"])');
            const phone = document.querySelector('.source-device .source-button');
            if (row && phone) {
              const dataTransfer = new DataTransfer();
              row.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer }));
              if (dataTransfer.types.length > 0) {
                phone.dispatchEvent(new DragEvent('drop', { bubbles: true, dataTransfer }));
                return done(true);
              }
            }
            if (attempts-- > 0) setTimeout(drag, 50);
            else done(false);
          };
          drag();`,
        args: [],
      });
      if (!dropped) throw new Error("Could not drag the loaded song to the phone");
      await click(".source-device .source-button");
      await find('.manual-tracks input[aria-label="Select First Light"]');
    }
    const projected = await wd("POST", `${s}/execute/async`, {
      script: `const done = arguments[arguments.length - 1];
        let attempts = 60;
        const check = () => {
          const label = document.querySelector('.sync-music .sync-capacity figcaption')?.textContent;
          if (label === 'Projected storage · 1 song' || attempts-- === 0) done(label);
          else setTimeout(check, 50);
        };
        check();`,
      args: [],
    });
    if (projected !== "Projected storage · 1 song")
      throw new Error(`Unexpected manual storage estimate: ${projected}`);
    await screenshot(`manual-${theme}`);
  }
  console.log(
    "Packaged Get Info, missing-file prompt, Albums and manual phone music passed in both themes",
  );
}
