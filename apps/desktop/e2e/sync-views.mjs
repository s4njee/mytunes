import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";

function seedOfflinePhone(dbPath) {
  const db = new DatabaseSync(dbPath);
  try {
    db.exec("PRAGMA busy_timeout = 5000");
    if (db.prepare("SELECT count(*) AS count FROM devices").get().count !== 0) {
      throw new Error("Expected a fresh smoke-test profile with no paired phones");
    }
    // This is only an offline UI fixture, with no phone identity or secret.
    db.prepare(
      `INSERT INTO devices (
        id, name, model, platform, cert_fingerprint, paired_at, sync_mode,
        capacity_bytes, free_bytes, audio_bytes, reported_reserve_bytes, reserve_free_bytes
      ) VALUES (?, 'Smoke test phone', 'Fixture model', 'android', ?, ?, 'all',
                32000000000, 5000000000, 2000000000, 1000000000, 0)`,
    ).run("00000000-0000-4000-8000-000000000002", Buffer.alloc(32), Date.now());
  } finally {
    db.close();
  }
}

export async function checkSyncViews({ dbPath, sessionPath: s, wd, find, settings }) {
  seedOfflinePhone(dbPath);
  const captureDirectory = process.env.MYTUNES_E2E_SCREENSHOTS;
  if (captureDirectory) mkdirSync(captureDirectory, { recursive: true });

  for (const theme of ["light", "dark"]) {
    const saved = await wd("POST", `${s}/execute/async`, {
      script: `
        const [settings, done] = arguments;
        window.__TAURI_INTERNALS__.invoke("window_settings_save", {settings}).then(
          result => done(result.theme), () => done(null)
        );
      `,
      args: [{ ...settings, theme }],
    });
    if (saved !== theme) throw new Error(`Could not save the ${theme} sync view theme`);
    await wd("POST", `${s}/refresh`, {});
    const phone = await find(`html[data-theme="${theme}"] .source-device .source-button`);
    await wd("POST", `${s}/element/${phone}/click`, {});
    await find(".sync-view .sync-start");
    const view = await wd("POST", `${s}/execute/sync`, {
      script: `
        const page = document.querySelector(".sync-view");
        const style = getComputedStyle(page);
        const capacity = page.querySelector(".sync-capacity figcaption");
        const storage = page.querySelector('[aria-label="Device storage"]');
        return {
          name: page.querySelector(".sync-metadata")?.textContent,
          storageLabel: capacity?.textContent,
          storageSegments: storage?.children.length,
          disabled: page.querySelector(".sync-start").disabled,
          visible: page.clientWidth > 0 && style.visibility === "visible",
          overflow: page.scrollWidth > page.clientWidth + 1,
        };
      `,
      args: [],
    });
    if (
      view.name !== "Smoke test phone" ||
      !view.storageLabel?.includes("32.0 GB capacity") ||
      view.storageSegments !== 3 ||
      view.disabled !== true ||
      !view.visible ||
      view.overflow
    ) {
      throw new Error(`Unexpected ${theme} sync view: ${JSON.stringify(view)}`);
    }
    if (captureDirectory) {
      const png = await wd("GET", `${s}/screenshot`);
      writeFileSync(resolve(captureDirectory, `sync-${theme}.png`), png, "base64");
    }
  }

  console.log("Packaged device storage and offline Sync controls rendered in both themes");
}
