import { copyFileSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { fileURLToPath } from "node:url";

const fixture = fileURLToPath(new URL("../../../fixtures/audio/smoke.wav", import.meta.url));

function seed(dbPath) {
  const db = new DatabaseSync(dbPath);
  try {
    db.exec("PRAGMA busy_timeout=5000");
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
      codec, duration_ms, bitrate, sample_rate, size_bytes, missing)
      VALUES (?, ?, ?, 'Sample artist', ?, 'wav', 250, 705, 44100, 22094, ?)`);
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
      );
    }
  } finally {
    db.close();
  }
}

export async function checkM5Library({ dbPath, sessionPath: s, wd, find, settings }) {
  seed(dbPath);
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
    await find(`html[data-theme="${theme}"] .track-table [data-track-index="2"]`);
    await find('.missing-track-mark[aria-label="Original file missing"]');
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
    await click('dialog.get-info[open] .info-actions button[type="button"]');

    await click('summary[aria-label="Preferences"]');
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
    await screenshot(`manual-${theme}`);
  }
  console.log(
    "Packaged Get Info, missing-file prompt, Albums and manual phone music passed in both themes",
  );
}
