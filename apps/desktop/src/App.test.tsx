import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import type { Channel } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import { App } from "./App";
import type {
  ScanUpdate,
  SyncProgress_Deserialize,
  ViewSpec_Deserialize,
  WindowSettings_Serialize,
} from "./bindings";
import { playlistTrackMime } from "./library/playlistDrag";

afterEach(async () => {
  cleanup();
  // An in-flight view may close after the component unmounts. Keep the Tauri
  // event mock installed until its pending IPC continuations have run.
  await new Promise((resolve) => setTimeout(resolve, 0));
  clearMocks();
  delete document.documentElement.dataset.theme;
});

const emptyTotals = { duration_ms: 0, size_bytes: 0 };

test("playlist folders open ordered views and accept a track drag", async () => {
  const views = new Map<string, string[]>();
  const tracks = ["Alpha", "Bravo"];
  let members: string[] = [];
  const nodes = [{ id: "folder", name: "Mixes", kind: "folder", parent_id: null as string | null }];
  const edits: unknown[] = [];
  mockIPC(
    (command, args) => {
      if (command === "window_settings_get") return { browser_visible: false };
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "playlist_list") return [...nodes];
      if (command === "playlist_edit") {
        const { edit } = args as {
          edit: {
            kind: string;
            name?: string;
            folder?: boolean;
            parent_id?: string;
            tracks?: string[];
          };
        };
        edits.push(edit);
        if (edit.kind === "create") {
          nodes.push({
            id: "set",
            name: edit.name ?? "",
            kind: "manual",
            parent_id: edit.parent_id ?? null,
          });
          return { revision: 1, created: "set" };
        }
        if (edit.kind === "append") members = [...members, ...(edit.tracks ?? [])];
        if (edit.kind === "reorder") members = [...members].reverse();
        return { revision: 2, created: null };
      }
      if (command === "view_open") {
        const { spec } = args as { spec: ViewSpec_Deserialize };
        const view = spec.source?.kind === "playlist" ? members : tracks;
        const id = String(views.size + 1);
        views.set(id, view);
        return { view_id: id, count: view.length, revision: 0, totals: emptyTotals };
      }
      if (command === "view_rows") {
        const { viewId } = args as { viewId: string };
        return (views.get(viewId) ?? []).map((title) => ({
          id: title,
          title,
          rating: 0,
          play_count: 0,
          checked: true,
        }));
      }
      if (command === "view_selection_stats") return { count: 2, totals: emptyTotals };
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );
  render(() => <App />);
  await screen.findByRole("button", { name: "Alpha" });
  fireEvent.click(await screen.findByRole("button", { name: "Mixes" }));
  fireEvent.click(screen.getByRole("button", { name: "New Playlist or Folder…" }));
  const editor = await screen.findByRole("dialog", { name: "New Playlist" });
  expect(within(editor).getByLabelText<HTMLSelectElement>("Inside").value).toBe("folder");
  fireEvent.input(within(editor).getByLabelText("Name"), { target: { value: "Set list" } });
  const create = within(editor).getByRole<HTMLButtonElement>("button", { name: "Create" });
  await waitFor(() => expect(create.disabled).toBe(false));
  fireEvent.click(create);
  await waitFor(() => {
    expect(screen.getByRole("button", { name: "Set list" }).getAttribute("aria-current")).toBe(
      "true",
    );
  });
  expect(edits[0]).toEqual({
    kind: "create",
    name: "Set list",
    folder: false,
    parent_id: "folder",
  });
  await screen.findByText("No songs in this view");
  fireEvent.click(screen.getByRole("button", { name: "Music" }));
  const [alpha, bravo] = await waitFor(() => [
    screen.getByRole("button", { name: "Alpha" }),
    screen.getByRole("button", { name: "Bravo" }),
  ]);
  fireEvent.click(alpha);
  await waitFor(() => expect(alpha.closest("tr")?.getAttribute("aria-selected")).toBe("true"));
  fireEvent.click(bravo, { ctrlKey: true });
  await waitFor(() => expect(bravo.closest("tr")?.getAttribute("aria-selected")).toBe("true"));

  const values = new Map<string, string>();
  const transfer = {
    get types() {
      return Array.from(values.keys());
    },
    getData: (key: string) => values.get(key) ?? "",
    setData: (key: string, value: string) => values.set(key, value),
  };
  const dispatch = (target: Element, type: string) => {
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", { value: transfer });
    Object.defineProperty(event, "clientY", { value: -1 });
    fireEvent(target, event);
  };
  const row = (control: Element) => {
    const parent = control.closest("tr");
    if (!parent) throw new Error("track row missing");
    return parent;
  };
  dispatch(row(alpha), "dragstart");
  expect(JSON.parse(values.get(playlistTrackMime) ?? "")).toMatchObject({
    tracks: ["Alpha", "Bravo"],
    indexes: [0, 1],
  });
  dispatch(screen.getByRole("button", { name: "Set list" }), "drop");
  await waitFor(() =>
    expect(edits[1]).toEqual({ kind: "append", id: "set", tracks: ["Alpha", "Bravo"] }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Set list" }));
  await waitFor(() =>
    expect(screen.getByRole("button", { name: "Set list" }).getAttribute("aria-current")).toBe(
      "true",
    ),
  );
  const playlistBravo = await screen.findByRole("button", { name: "Bravo" });
  const playlistAlpha = await screen.findByRole("button", { name: "Alpha" });
  fireEvent.click(playlistBravo);
  await waitFor(() => expect(row(playlistAlpha).getAttribute("aria-selected")).toBe("false"));
  dispatch(row(playlistBravo), "dragstart");
  dispatch(row(playlistAlpha), "drop");
  await waitFor(() => expect(edits[2]).toMatchObject({ kind: "reorder", indexes: [1], before: 0 }));
});

test("the LCD shows import progress and the library keeps the duplicate notice", async () => {
  let updates: Channel<ScanUpdate> | undefined;
  mockIPC(
    (command, args) => {
      if (command === "subscribe_scan") {
        updates = (args as { channel: Channel<ScanUpdate> }).channel;
        return null;
      }
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "subscribe_player") return null;
      if (command === "browser_facets") return { genres: [], artists: [], albums: [] };
      if (command === "window_settings_get") return {};
      if (command === "view_open")
        return { view_id: "1", count: 0, revision: 0, totals: emptyTotals };
      if (command === "view_rows") return [];
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );
  render(() => <App />);
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("0 songs, 0 min, 0 B"));
  expect(updates).toBeDefined();
  updates?.onmessage({
    state: "scanning",
    progress: { scanned: 312, total_estimate: 1204, current_path: "/music/Track.wav" },
  });
  const progress = await screen.findByRole("progressbar", { name: "Import progress" });
  expect(progress.getAttribute("value")).toBe("312");
  expect(progress.getAttribute("max")).toBe("1204");
  updates?.onmessage({ state: "finished", duplicates: 1, errors: 0 });
  await waitFor(() => {
    expect(screen.queryByRole("progressbar")).toBeNull();
    expect(screen.getByRole("status").textContent).toContain("Duplicate found");
  });
});

test("browser selections compose with debounced search and the search shortcuts", async () => {
  const specs: ViewSpec_Deserialize[] = [];
  mockIPC(
    (command, args) => {
      if (command === "window_settings_get") return { browser_visible: true };
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "view_open") {
        specs.push((args as { spec: ViewSpec_Deserialize }).spec);
        return { view_id: String(specs.length), count: 0, revision: 0, totals: emptyTotals };
      }
      if (command === "browser_facets") {
        return {
          genres: [{ name: "Jazz", compilation: false }],
          artists: [{ name: "Compilations", compilation: true }],
          albums: [{ name: "Collection", compilation: false }],
        };
      }
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );
  render(() => <App />);
  fireEvent.click(await screen.findByRole("button", { name: "Jazz" }));
  await waitFor(() => expect(specs.at(-1)?.genre).toBe("Jazz"));
  fireEvent.click(screen.getByRole("button", { name: "Compilations" }));
  await waitFor(() => expect(specs.at(-1)).toMatchObject({ genre: "Jazz", compilation: true }));
  fireEvent.click(screen.getByRole("button", { name: "Collection" }));
  await waitFor(() => expect(specs.at(-1)?.album).toBe("Collection"));

  const input = screen.getByRole<HTMLInputElement>("searchbox", { name: "Search library" });
  fireEvent.keyDown(document, { key: "f", ctrlKey: true });
  expect(document.activeElement).toBe(input);
  fireEvent.input(input, { target: { value: "b" } });
  fireEvent.input(input, { target: { value: "blue" } });
  expect(specs.at(-1)?.query).toBeUndefined();
  await waitFor(() =>
    expect(specs.at(-1)).toMatchObject({
      genre: "Jazz",
      compilation: true,
      album: "Collection",
      query: "blue",
    }),
  );
  expect(specs.some((spec) => spec.query === "b")).toBe(false);
  fireEvent.keyDown(input, { key: "Escape" });
  await waitFor(() => {
    expect(input.value).toBe("");
    expect(specs.at(-1)?.query).toBeUndefined();
  });
});

test("the desktop renders saved settings and updates the backend when appearance changes", async () => {
  const settings: WindowSettings_Serialize = {
    theme: "dark",
    sidebar_width: 250,
    browser_height: 190,
    browser_visible: false,
    artwork_visible: true,
    columns: [{ column: "genre", visible: false, width: null }],
    sort: { column: "album", direction: "descending" },
  };
  const saved: unknown[] = [];
  mockIPC(
    (command, args) => {
      if (command === "window_settings_get") return settings;
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "subscribe_player") return null;
      if (command === "browser_facets") return { genres: [], artists: [], albums: [] };
      if (command === "subscribe_scan") return null;
      if (command === "window_settings_save") {
        saved.push(args);
        return settings;
      }
      if (command === "view_open") {
        expect(args).toEqual({ spec: { sort: settings.sort } });
        return { view_id: "1", count: 0, revision: 0, totals: emptyTotals };
      }
      if (command === "view_rows") return [];
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );

  const { container } = render(() => <App />);
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("0 songs, 0 min, 0 B"));
  expect(document.documentElement.dataset.theme).toBe("dark");
  expect(screen.queryByRole("region", { name: "Column browser" })).toBeNull();
  expect(screen.queryByRole("columnheader", { name: "Genre" })).toBeNull();
  expect(screen.getByRole("columnheader", { name: "Album" }).getAttribute("aria-sort")).toBe(
    "descending",
  );
  expect(
    container
      .querySelector<HTMLElement>(".library-window")
      ?.style.getPropertyValue("--window-sidebar"),
  ).toBe("250px");

  fireEvent.click(screen.getByRole("button", { name: "Browse" }));
  await waitFor(() =>
    expect(saved).toEqual([{ settings: { ...settings, browser_visible: true } }]),
  );
  expect(screen.getByRole("region", { name: "Column browser" })).toBeDefined();
});

test("the footer displays view totals and replaces them with multi-selection totals", async () => {
  mockIPC(
    (command, args) => {
      if (command === "window_settings_get") return { browser_visible: false };
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "view_open") {
        return {
          view_id: "1",
          count: 3,
          revision: 0,
          totals: { duration_ms: 172_800_000, size_bytes: 3_000_000_000 },
        };
      }
      if (command === "view_rows") {
        return ["Alpha", "Bravo", "Charlie"].map((title) => ({
          id: title,
          title,
          rating: 0,
          play_count: 0,
          checked: true,
        }));
      }
      if (command === "view_selection_stats") {
        expect(args).toEqual({ viewId: "1", indexes: [0, 2] });
        return { count: 2, totals: { duration_ms: 7_200_000, size_bytes: 8_000_000 } };
      }
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );
  render(() => <App />);
  const footer = screen.getByRole("status");
  const alpha = await screen.findByRole("button", { name: "Alpha" });
  const charlie = screen.getByRole("button", { name: "Charlie" });
  expect(footer.textContent).toBe("3 songs, 2 days, 3 GB");
  fireEvent.click(alpha);
  await waitFor(() => expect(alpha.closest("tr")?.getAttribute("aria-selected")).toBe("true"));
  fireEvent.click(charlie, { ctrlKey: true });
  await waitFor(() => expect(footer.textContent).toBe("2 of 3 songs selected, 2 hours, 8 MB"));
  fireEvent.click(alpha);
  await waitFor(() => expect(footer.textContent).toBe("3 songs, 2 days, 3 GB"));
});

test("Allow Wi-Fi sync saves the preference and shows that the server is listening", async () => {
  const calls: unknown[] = [];
  mockIPC(
    (command, args) => {
      if (command === "window_settings_get") return {};
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: false, running: false, port: null, error: null };
      if (command === "sync_devices_list") return [];
      if (command === "sync_set_enabled") {
        calls.push(args);
        return { enabled: true, running: true, port: 47123, error: null };
      }
      if (command === "sync_set_fixed_port") {
        calls.push(args);
        const { port } = args as { port: number | null };
        return { enabled: true, running: true, port: port ?? 47123, fixed_port: port, error: null };
      }
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "browser_facets") return { genres: [], artists: [], albums: [] };
      if (command === "view_open")
        return { view_id: "1", count: 0, revision: 0, totals: emptyTotals };
      if (command === "view_rows") return [];
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );

  render(() => <App />);
  // Let startup finish before the test ends, so cleanup doesn't race it.
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("0 songs, 0 min, 0 B"));
  const toggle = await screen.findByRole("checkbox", { name: "Allow Wi-Fi sync" });
  await waitFor(() => expect((toggle as HTMLInputElement).disabled).toBe(false));
  expect((toggle as HTMLInputElement).checked).toBe(false);
  expect(await screen.findByText("Paired phones can't sync while this is off.")).toBeDefined();

  fireEvent.click(toggle);
  await waitFor(() => expect(calls).toEqual([{ enabled: true }]));
  expect(await screen.findByText("Paired phones can sync over Wi-Fi (port 47123).")).toBeDefined();
  expect((toggle as HTMLInputElement).checked).toBe(true);

  const port = screen.getByRole("textbox", { name: "Wi-Fi sync port" });
  const applyPort = screen.getByRole("button", { name: "Apply port" }) as HTMLButtonElement;
  fireEvent.input(port, { target: { value: "65536" } });
  await waitFor(() => expect(port.getAttribute("aria-invalid")).toBe("true"));
  expect(applyPort.disabled).toBe(true);
  fireEvent.input(port, { target: { value: "48111" } });
  await waitFor(() => expect(applyPort.disabled).toBe(false));
  fireEvent.click(applyPort);
  await screen.findByText("Paired phones can sync over Wi-Fi (port 48111).");
  await waitFor(() => expect((port as HTMLInputElement).value).toBe("48111"));

  fireEvent.input(port, { target: { value: "" } });
  await waitFor(() => expect(applyPort.disabled).toBe(false));
  fireEvent.click(applyPort);
  await screen.findByText("Paired phones can sync over Wi-Fi (port 47123).");
  expect(calls).toEqual([{ enabled: true }, { port: 48111 }, { port: null }]);
});

test("pairing a phone shows the code, announces the phone, and Forget removes it", async () => {
  const calls: { command: string; args: unknown }[] = [];
  let paired = false;
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      if (command === "window_settings_get") return {};
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: true, running: true, port: 47123, error: null };
      if (command === "sync_devices_list")
        return paired
          ? [
              {
                id: "phone-1",
                name: "Kitchen iPhone",
                model: null,
                platform: "ios",
                paired_at: 1,
                last_sync_at: null,
              },
            ]
          : [];
      if (command === "sync_pair_begin")
        return {
          qr_svg: '<svg xmlns="http://www.w3.org/2000/svg"></svg>',
          hosts: ["192.168.50.10:47123"],
          expires_at: Date.now() + 300_000,
          server_name: "Test PC",
        };
      if (command === "sync_pair_cancel") return null;
      if (command === "sync_device_forget") {
        paired = false;
        return true;
      }
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "browser_facets") return { genres: [], artists: [], albums: [] };
      if (command === "view_open")
        return { view_id: "1", count: 0, revision: 0, totals: emptyTotals };
      if (command === "view_rows") return [];
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );

  render(() => <App />);
  // Startup registers the event listeners before loading the first view.
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("0 songs, 0 min, 0 B"));
  fireEvent.click(await screen.findByRole("button", { name: "Pair a Phone…" }));
  expect(await screen.findByRole("img", { name: "Pairing QR code for Test PC" })).toBeDefined();
  expect(screen.getByText(/Code expires in [45]:\d\d/)).toBeDefined();
  expect(screen.getByText(/192\.168\.50\.10:47123/)).toBeDefined();

  paired = true;
  await emit("device-paired", { id: "phone-1", name: "Kitchen iPhone" });
  expect(await screen.findByText("Paired with Kitchen iPhone.")).toBeDefined();
  await waitFor(() => expect(screen.getByRole("button", { name: "Kitchen iPhone" })).toBeDefined());
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(calls.some((c) => c.command === "sync_pair_cancel")).toBe(false);

  fireEvent.click(screen.getByRole("button", { name: "Forget Kitchen iPhone" }));
  fireEvent.click(await screen.findByRole("button", { name: "Confirm forgetting Kitchen iPhone" }));
  await waitFor(() =>
    expect(calls.find((c) => c.command === "sync_device_forget")?.args).toEqual({ id: "phone-1" }),
  );
  await waitFor(() => expect(screen.queryByRole("button", { name: "Kitchen iPhone" })).toBeNull());
});

test("selecting a phone shows its sync view, which follows the sync stream", async () => {
  let progress: Channel<SyncProgress_Deserialize> | undefined;
  const iphone = {
    id: "phone-1",
    name: "iPhone",
    model: "iPhone14,2",
    platform: "ios",
    paired_at: 0,
    last_sync_at: null,
  };
  let reports = false;
  let online = true;
  const disconnects: string[] = [];
  mockIPC(
    (command, args) => {
      if (command === "subscribe_sync") {
        progress = (args as { channel: Channel<SyncProgress_Deserialize> }).channel;
        return null;
      }
      if (command === "subscribe_player" || command === "subscribe_scan") return null;
      if (command === "import_settings_get") return { copy_files: false, watched_folders: [] };
      if (command === "sync_status_get")
        return { enabled: true, running: true, port: 44399, error: null };
      if (command === "sync_devices_online") return online ? [iphone.id] : [];
      if (command === "sync_device_disconnect") {
        disconnects.push((args as { id: string }).id);
        online = false;
        return null;
      }
      if (command === "sync_devices_list")
        return reports
          ? [{ ...iphone, capacity_bytes: 128e9, free_bytes: 36e9, audio_bytes: 24e9 }]
          : [iphone];
      if (command === "browser_facets") return { genres: [], artists: [], albums: [] };
      if (command === "window_settings_get") return {};
      if (command === "view_open")
        return { view_id: "1", count: 0, revision: 0, totals: emptyTotals };
      if (command === "view_rows") return [];
      throw new Error(`unexpected command ${command}`);
    },
    { shouldMockEvents: true },
  );
  render(() => <App />);
  // Let startup finish before the test does.
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("0 songs, 0 min, 0 B"));
  fireEvent.click(await screen.findByRole("button", { name: "iPhone" }));
  expect(await screen.findByText("Not syncing")).toBeTruthy();
  expect(screen.getByText(/Last synced never/)).toBeTruthy();
  expect(screen.queryByRole("grid")).toBeNull();

  const update = (changes: Partial<SyncProgress_Deserialize>) =>
    progress?.onmessage({
      device_id: "phone-1",
      device_name: "iPhone",
      stage: "copying",
      files_done: 1204,
      files_total: 13418,
      bytes_done: 8_600_000_000,
      bytes_total: 96_000_000_000,
      albums_done: 12,
      albums_total: 137,
      removed: 0,
      current_title: "Bohemian Rhapsody",
      current_artist: "Queen",
      updated_ms: Date.now(),
      ...changes,
    });
  await waitFor(() => expect(progress).toBeDefined());
  expect(screen.getByText("Storage will appear after the phone starts a sync.")).toBeTruthy();
  reports = true;
  update({ stage: "preparing" });
  const storage = await screen.findByRole("list", { name: "Device storage" });
  expect(screen.getByText("128.0 GB capacity · Reported at sync start")).toBeTruthy();
  expect(within(storage).getByText("Audio 24.0 GB")).toBeTruthy();
  expect(within(storage).getByText("Other 68.0 GB")).toBeTruthy();
  expect(within(storage).getByText("Free 36.0 GB")).toBeTruthy();
  update({});
  expect(await screen.findByText("Do not disconnect.")).toBeTruthy();
  expect(screen.getByText("Syncing")).toBeTruthy();
  expect(screen.getByText("Copying 1,204 of 13,418")).toBeTruthy();
  expect(screen.getByText("8.6 of 96.0 GB")).toBeTruthy();
  expect(screen.getByText("Bohemian Rhapsody")).toBeTruthy();
  expect(screen.getByText("Queen")).toBeTruthy();
  expect(screen.getByText("12 of 137 albums ready to play")).toBeTruthy();
  expect(screen.getByRole("progressbar").getAttribute("aria-valuenow")).toBe("9");

  update({ stage: "complete", files_done: 13418, albums_done: 137, current_title: null });
  expect(await screen.findByText("Sync complete")).toBeTruthy();
  expect(
    screen.getByText("13,418 songs added · 0 removed. 137 albums ready to play."),
  ).toBeTruthy();

  // A copying sync that stops changing has lost its phone.
  update({ updated_ms: Date.now() - 120_000 });
  expect(await screen.findByText("Sync stopped")).toBeTruthy();
  expect(
    screen.getByText(
      "Lost the connection to iPhone. The 12 albums copied so far are ready to play; the rest continues next time.",
    ),
  ).toBeTruthy();

  expect(await screen.findByRole("img", { name: "iPhone: Online" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Disconnect iPhone" }));
  expect(await screen.findByRole("img", { name: "iPhone: Offline" })).toBeTruthy();
  expect(disconnects).toEqual([iphone.id]);
  expect(screen.getByRole("button", { name: "iPhone" })).toBeTruthy();
  update({ stage: "disconnected" });
  expect(await screen.findByText(/Disconnected iPhone from this computer/)).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "Music" }));
  expect(await screen.findByRole("grid")).toBeTruthy();
});
