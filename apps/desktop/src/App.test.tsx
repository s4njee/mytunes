import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import type { Channel } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import { App } from "./App";
import type { ScanUpdate, ViewSpec_Deserialize, WindowSettings_Serialize } from "./bindings";

afterEach(() => {
  cleanup();
  clearMocks();
  delete document.documentElement.dataset.theme;
});

const emptyTotals = { duration_ms: 0, size_bytes: 0 };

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
  expect(await screen.findByRole("img", { name: "Pairing code for Test PC" })).toBeDefined();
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
