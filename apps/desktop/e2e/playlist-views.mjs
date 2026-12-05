import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

export async function checkPlaylistViews({ sessionPath: s, wd, find, settings }) {
  const invoke = (command, params) =>
    wd("POST", `${s}/execute/async`, {
      script: `
        const [command, params, done] = arguments;
        window.__TAURI_INTERNALS__.invoke(command, params).then(done, error =>
          done({ error: error?.kind ?? String(error) })
        );
      `,
      args: [command, params],
    });
  const click = async (selector) => wd("POST", `${s}/element/${await find(selector)}/click`, {});
  const text = async (selector) => wd("GET", `${s}/element/${await find(selector)}/text`);
  const captureDirectory = process.env.MYTUNES_E2E_SCREENSHOTS;
  if (captureDirectory) mkdirSync(captureDirectory, { recursive: true });

  const folder = await invoke("playlist_edit", {
    edit: { kind: "create", name: "Road Trips", folder: true, parent_id: null },
  });
  if (!folder?.created)
    throw new Error(`Could not create a playlist folder: ${JSON.stringify(folder)}`);

  await wd("POST", `${s}/refresh`, {});
  const list = 'section[aria-label="Playlists"]';
  await click(`${list} .source-playlist .source-button`);
  if ((await text(".playlist-folder-view h2")) !== "Road Trips") {
    throw new Error("The folder did not open");
  }
  await click(`${list} button.source-action`);
  const editor = "dialog.playlist-editor[open]";
  await find(editor);
  const create = await wd("POST", `${s}/execute/sync`, {
    script: `
      const dialog = document.querySelector(arguments[0]);
      const input = dialog.querySelector("input");
      input.value = "Mountain Roads";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      return dialog.querySelectorAll("select")[1].value;
    `,
    args: [editor],
  });
  if (create !== folder.created) throw new Error("New playlists should default to the open folder");
  await click(`${editor} button[type="submit"]:enabled`);
  await find(`${list} .source-playlist:nth-child(2) .source-button[aria-current="true"]`);
  const sources = await invoke("playlist_list", {});
  const playlist =
    Array.isArray(sources) && sources.find((source) => source.name === "Mountain Roads");
  if (playlist?.kind !== "manual" || playlist.parent_id !== folder.created) {
    throw new Error(`Could not create a nested playlist: ${JSON.stringify(sources)}`);
  }
  const view = await invoke("view_open", {
    spec: { source: { kind: "playlist", playlist_id: playlist.id } },
  });
  const ids = await invoke("view_track_ids", { viewId: view?.view_id, indexes: [] });
  if (!Array.isArray(ids) || ids.length !== 0) throw new Error("Could not resolve playlist rows");

  for (const theme of ["light", "dark"]) {
    const saved = await invoke("window_settings_save", { settings: { ...settings, theme } });
    if (saved.theme !== theme) throw new Error(`Could not save the ${theme} playlist view theme`);
    await wd("POST", `${s}/refresh`, {});
    const nested = `html[data-theme="${theme}"] ${list} .source-playlist:nth-child(2) .source-button`;
    await find(`${nested} .source-name`);
    const label = await wd("POST", `${s}/execute/sync`, {
      script: `
        const element = document.querySelector(arguments[0]);
        const bounds = element.getBoundingClientRect();
        return { text: element.textContent, width: bounds.width, height: bounds.height };
      `,
      args: [`${nested} .source-name`],
    });
    if (label?.text !== "Mountain Roads" || label.width < 10 || label.height < 8)
      throw new Error(`The nested playlist label did not render: ${JSON.stringify(label)}`);
    await click(nested);
    await find(`${nested}[aria-current="true"]`);
    await find(".track-table");
    if (captureDirectory) {
      const png = await wd("GET", `${s}/screenshot`);
      writeFileSync(resolve(captureDirectory, `playlists-${theme}.png`), png, "base64");
    }
  }
  console.log("Packaged playlist creation and folder views passed in both themes");
}
