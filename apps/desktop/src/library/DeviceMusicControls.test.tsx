import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, test } from "vitest";
import type { MusicSettings_Serialize } from "../bindings";
import { DeviceMusicControls } from "./DeviceMusicControls";

afterEach(cleanup);

test("manual mode lists installed songs, queues Delete, and confirms the automatic switch", async () => {
  let saved: MusicSettings_Serialize = {
    mode: "manual",
    playlists: [],
    artists: [],
    albums: [],
    genres: [],
    only_checked: true,
    reserve_bytes: null,
    auto_sync: true,
  };
  let songs = [
    { id: "a", title: "Alpha", artist: "Ada", album: "Coast", installed: true, missing: false },
  ];
  const trackEdits: unknown[] = [];
  mockIPC((command, args) => {
    if (command === "sync_device_music_get")
      return {
        settings: saved,
        choices: { playlists: [], artists: [], albums: [], genres: [] },
        estimate: null,
      };
    if (command === "sync_device_manual_tracks") return songs;
    if (command === "sync_device_manual_edit") {
      trackEdits.push(args);
      songs = [];
      return songs;
    }
    if (command === "sync_device_music_save") {
      saved = (args as { settings: MusicSettings_Serialize }).settings;
      return null;
    }
    throw new Error(`unexpected IPC: ${command}`);
  });
  render(() => (
    <DeviceMusicControls id="phone-1" name="Pod" capacity={null} online running={false} />
  ));
  const song = await screen.findByRole("checkbox", { name: "Select Alpha" });
  expect(screen.getByText("On phone")).toBeTruthy();
  fireEvent.click(song);
  const remove = screen.getByRole<HTMLButtonElement>("button", { name: "Remove Selected" });
  await waitFor(() => expect(remove.disabled).toBe(false));
  fireEvent.keyDown(song, { key: "Delete" });
  expect(await screen.findByText("No songs selected for this phone yet.")).toBeTruthy();
  expect(trackEdits).toEqual([{ id: "phone-1", edit: { kind: "remove_tracks", ids: ["a"] } }]);
  fireEvent.click(screen.getByRole("radio", { name: "Entire music library" }));
  expect((await screen.findByRole("alert")).textContent).toContain(
    "replaces this phone’s manual selection",
  );
  expect(saved.mode).toBe("manual");
  fireEvent.click(screen.getByRole("button", { name: "Switch to Automatic" }));
  await waitFor(() => expect(saved.mode).toBe("all"));
});

test("saved collections update the projection and an over-capacity phone cannot start", async () => {
  let saved: MusicSettings_Serialize = {
    mode: "all",
    playlists: [],
    artists: [],
    albums: [],
    genres: [],
    only_checked: true,
    reserve_bytes: null,
    auto_sync: true,
  };
  const starts: string[] = [];
  const estimate = () => ({
    audio_bytes: saved.playlists.length ? 43e9 : 4e9,
    free_bytes: saved.playlists.length ? 0 : 37e9,
    other_bytes: 23e9,
    extra_bytes: saved.playlists.length ? 2e9 : 0,
    tracks: saved.playlists.length ? 125 : 2,
  });
  mockIPC((command, args) => {
    if (command === "sync_device_music_get") {
      return {
        settings: saved,
        choices: {
          playlists: [{ id: "favorites", label: "Favorites" }],
          artists: [],
          albums: [],
          genres: [],
        },
        estimate: estimate(),
      };
    }
    if (command === "sync_device_music_save") {
      saved = (args as { settings: MusicSettings_Serialize }).settings;
      return estimate();
    }
    if (command === "sync_device_start") {
      starts.push((args as { id: string }).id);
      return "queued";
    }
    throw new Error(`unexpected IPC: ${command}`);
  });

  render(() => (
    <DeviceMusicControls id="phone-1" name="iPhone" capacity={64e9} online running={false} />
  ));
  await screen.findByText("Projected storage · 2 songs");
  fireEvent.click(
    screen.getByRole("radio", { name: "Selected playlists, artists, albums and genres" }),
  );
  await waitFor(() => expect(saved.mode).toBe("selected"));
  const playlists = await screen.findByText(/Playlists \(0 selected\)/);
  const details = playlists.closest("details");
  if (!details) throw new Error("missing playlist disclosure");
  details.open = true;
  fireEvent(details, new Event("toggle"));
  const favorites = await screen.findByRole("checkbox", { name: "Favorites" });
  fireEvent.click(favorites);

  expect(await screen.findByText("Not enough space on iPhone: remove 2.0 GB.")).toBeTruthy();
  expect(await screen.findByText("Projected storage · 125 songs")).toBeTruthy();
  const sync = screen.getByRole("button", { name: "Sync" }) as HTMLButtonElement;
  expect(sync.disabled).toBe(true);
  fireEvent.click(sync);
  expect(starts).toEqual([]);

  fireEvent.click(favorites);
  await waitFor(() => expect(sync.disabled).toBe(false));
  fireEvent.click(screen.getByRole("checkbox", { name: "Only sync checked songs" }));
  await waitFor(() => expect(saved.only_checked).toBe(false));
  fireEvent.change(screen.getByRole("combobox", { name: "Reserve free space" }), {
    target: { value: "5000000000" },
  });
  await waitFor(() => expect(saved.reserve_bytes).toBe(5e9));
  fireEvent.click(
    screen.getByRole("checkbox", { name: "Automatically sync when this phone connects" }),
  );
  await waitFor(() => expect(saved.auto_sync).toBe(false));
  await waitFor(() => expect(sync.disabled).toBe(false));
  fireEvent.click(sync);
  expect(await screen.findByText("Sync requested. Waiting for iPhone…")).toBeTruthy();
  expect(starts).toEqual(["phone-1"]);
});
