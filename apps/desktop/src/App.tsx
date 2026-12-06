import { Channel } from "@tauri-apps/api/core";
import { createEffect, createMemo, createSignal, onCleanup } from "solid-js";
import {
  type BrowserFacets,
  type BrowserOption,
  commands,
  events,
  type ImportSettings,
  type PairedDevice_Serialize,
  type PairingSheet as PairingSheetData,
  type PlayerAction,
  type PlayerEvent_Deserialize,
  type PlaylistEdit_Deserialize as PlaylistEdit,
  type PlaylistNode_Serialize as PlaylistNode,
  type ScanUpdate,
  type SelectionStats,
  type SyncProgress_Deserialize,
  type SyncStatus_Serialize,
  type TrackColumn,
  type TrackRow_Serialize,
  type TrackSort,
  type ViewSpec_Deserialize,
  type WindowSettings_Serialize,
} from "./bindings";
import { type Album, AlbumGrid } from "./library/AlbumGrid";
import { type FacetLabel, facetLabels } from "./library/ColumnBrowser";
import { GetInfo, type InfoPatch, type InfoRow } from "./library/GetInfo";
import { artUrl, LIBRARY_PAGE_SIZE, type LibraryPages, openLibraryPages } from "./library/ipc";
import { LibraryWindow, type SourceGroup, type Track } from "./library/LibraryWindow";
import { MissingTrack } from "./library/MissingTrack";
import { PairingSheet } from "./library/PairingSheet";
import {
  type ExistingPlaylist,
  PlaylistDialog,
  type PlaylistDraft,
} from "./library/PlaylistDialog";
import { SyncView } from "./library/SyncView";
import { viewSummary } from "./library/viewSummary";

type BrowseSelection = Record<FacetLabel, BrowserOption | null>;
const emptyFacets: BrowserFacets = { genres: [], artists: [], albums: [] };
function displayTrack(row: TrackRow_Serialize): Track {
  return {
    id: row.id,
    name: row.title ?? "Untitled",
    seconds: Math.floor((row.duration_ms ?? 0) / 1000),
    artist: row.artist ?? "Unknown Artist",
    album: row.album ?? "Unknown Album",
    albumArtist: row.album_artist ?? undefined,
    genre: row.genre ?? "",
    year: row.year ?? undefined,
    trackNumber: row.track_no ?? undefined,
    dateAdded: row.date_added ?? undefined,
    lastPlayed: row.last_played_at ?? undefined,
    kind: row.codec
      ? `${row.codec.toUpperCase()}${row.bitrate ? ` · ${row.bitrate.toLocaleString()} kbps` : ""}`
      : undefined,
    size: row.size_bytes ?? undefined,
    rating: Math.max(0, Math.min(5, Math.round(row.rating / 20))),
    plays: row.play_count,
    checked: row.checked,
    missing: row.missing,
  };
}

/** The desktop library window backed by the local Rust library. */
export function App() {
  const [settings, setSettings] = createSignal<WindowSettings_Serialize>();
  const [browser, setBrowser] = createSignal(emptyFacets);
  const [selection, setSelection] = createSignal<BrowseSelection>({
    Genre: null,
    Artist: null,
    Album: null,
  });
  const [search, setSearch] = createSignal("");
  const [importSettings, setImportSettings] = createSignal<ImportSettings>();
  const [syncStatus, setSyncStatus] = createSignal<SyncStatus_Serialize>();
  const [devices, setDevices] = createSignal<PairedDevice_Serialize[]>([]);
  const [onlineDevices, setOnlineDevices] = createSignal(new Set<string>());
  // Music, or the stable ID of a phone, playlist or folder.
  const [activeSource, setActiveSource] = createSignal("Music");
  const [playlists, setPlaylists] = createSignal<PlaylistNode[]>([]);
  const [playlistSort, setPlaylistSort] = createSignal<TrackSort>();
  const activePlaylist = createMemo(() =>
    playlists().find((playlist) => playlist.id === activeSource()),
  );
  const [playlistEditor, setPlaylistEditor] = createSignal<"create" | ExistingPlaylist>();
  const [playlistBusy, setPlaylistBusy] = createSignal(false);
  const [playlistError, setPlaylistError] = createSignal("");
  const [infoRows, setInfoRows] = createSignal<InfoRow[]>();
  const [infoBusy, setInfoBusy] = createSignal(false);
  const [infoError, setInfoError] = createSignal("");
  const [albumsMode, setAlbumsMode] = createSignal(false);
  const [albums, setAlbums] = createSignal<Album[]>([]);
  const [albumSelection, setAlbumSelection] = createSignal<string>();
  const [openedAlbum, setOpenedAlbum] = createSignal<string>();
  const albumGridVisible = () => albumsMode() && activeSource() === "Music" && !openedAlbum();
  const focusedAlbum = () => albums().find(({ key }) => key === albumSelection());
  let albumRequest = 0;
  const [missing, setMissing] = createSignal<{ id: string; stage: "locate" | "search" }>();
  const [locateBusy, setLocateBusy] = createSignal(false);
  const [locateError, setLocateError] = createSignal("");
  let infoRequest = 0;
  let gridSelection: { view: string; indexes: number[] } | undefined;
  let playlistEditorRequest = 0;
  const [syncProgress, setSyncProgress] = createSignal<SyncProgress_Deserialize>();
  const [manualRevision, setManualRevision] = createSignal(0);
  const activeDevice = createMemo(() => devices().find((device) => device.id === activeSource()));
  // undefined: sheet closed; null: the server could not start.
  const [pairing, setPairing] = createSignal<PairingSheetData | null>();
  const [pairedName, setPairedName] = createSignal<string>();
  const [pairingError, setPairingError] = createSignal<string>();
  const playlistSources = createMemo(() => {
    const groups = new Map<string | null, PlaylistNode[]>();
    for (const item of playlists()) {
      const group = groups.get(item.parent_id) ?? [];
      group.push(item);
      groups.set(item.parent_id, group);
    }
    const result: { item: PlaylistNode; depth: number }[] = [];
    const seen = new Set<string>();
    const add = (parent: string | null, depth: number) => {
      for (const item of groups.get(parent) ?? []) {
        if (seen.has(item.id)) continue;
        seen.add(item.id);
        result.push({ item, depth });
        if (item.kind === "folder") add(item.id, depth + 1);
      }
    };
    add(null, 0);
    return result;
  });
  const sources = createMemo<SourceGroup[]>(() => [
    { label: "Library", sources: [{ name: "Music", icon: "music" }] },
    {
      label: "Devices",
      sources: devices().map((device) => ({
        id: device.id,
        name: device.name,
        icon: "phone",
        eject: true,
        online: onlineDevices().has(device.id),
        dropTracks: (ids: string[]) =>
          void editManualDevice(device.id, { kind: "add_tracks", ids }),
        dropPlaylist: (id: string) =>
          void editManualDevice(device.id, { kind: "add_playlist", id }),
      })),
      action: { label: "Pair a Phone…", icon: "add", run: () => void startPairing() },
    },
    {
      label: "Playlists",
      sources: playlistSources().map(({ item, depth }) => ({
        id: item.id,
        name: item.name,
        icon: item.kind === "folder" ? "folder" : "playlist",
        depth,
        dragPlaylist: item.kind !== "folder",
        manage: () => void managePlaylist(item),
        dropTracks:
          item.kind === "manual" || item.kind === "otg"
            ? (tracks: string[]) => void editPlaylist({ kind: "append", id: item.id, tracks })
            : undefined,
      })),
      action: {
        label: "New Playlist or Folder…",
        icon: "add",
        run: () => {
          playlistEditorRequest += 1;
          setPlaylistError("");
          setPlaylistEditor("create");
        },
      },
      orderAction:
        activePlaylist() && playlistSort()
          ? {
              label: "Playlist Order",
              icon: "playlist",
              run: () => {
                setPlaylistSort(undefined);
                void loadView(currentSpec(null)).catch(() =>
                  reportError("Could not restore playlist order."),
                );
              },
            }
          : undefined,
    },
  ]);
  const [scan, setScan] = createSignal<ScanUpdate>();
  const [preferenceBusy, setPreferenceBusy] = createSignal(false);
  const [preferenceError, setPreferenceError] = createSignal("");
  const [visibleRows, setVisibleRows] = createSignal({
    offset: 0,
    rows: [] as TrackRow_Serialize[],
  });
  const [openedView, setOpenedView] = createSignal<LibraryPages["view"]>();
  const [selectionStats, setSelectionStats] = createSignal<SelectionStats>();
  const [trackScrollKey, setTrackScrollKey] = createSignal("");
  const [selectedRow, setSelectedRow] = createSignal<TrackRow_Serialize>();
  const [player, setPlayer] = createSignal<PlayerEvent_Deserialize>();
  const [playingTrack, setPlayingTrack] = createSignal<TrackRow_Serialize>();
  const [actionNotice, setActionNotice] = createSignal("");
  const [summaryMessage, setSummaryMessage] = createSignal("Opening library…");
  let view: LibraryPages | undefined;
  let stopLibraryEvents: (() => void) | undefined;
  let stopBrowserEvents: (() => void) | undefined;
  let stopPairEvents: (() => void) | undefined;
  let stopAlbumEvents: (() => void) | undefined;
  let stopArtworkEvents: (() => void) | undefined;
  let searchTimer: ReturnType<typeof setTimeout> | undefined;
  let committedSearch = "";
  let facetRequest = "";
  let currentRevision = 0;
  let generation = 0;
  let pageRequest = "";
  let selectionRequest = 0;
  let dragSelection: { viewId: string; key: string; tracks: string[] } | undefined;
  let playlistRequest = 0;
  let disposed = false;
  let saves: Promise<void> = Promise.resolve();

  function reportError(message: string) {
    setSummaryMessage(message);
  }

  function summary() {
    const current = openedView();
    return summaryMessage() || (current ? viewSummary(current, selectionStats()) : "");
  }

  async function loadSelectionStats(indexes: number[]) {
    const current = view;
    const request = ++selectionRequest;
    if (!current || indexes.length < 2) {
      setSelectionStats(undefined);
      return;
    }
    try {
      const result = await commands.viewSelectionStats(current.view.view_id, indexes);
      if (!disposed && view === current && request === selectionRequest) {
        setSelectionStats(result.status === "ok" ? result.data : undefined);
      }
    } catch {
      if (!disposed && request === selectionRequest) setSelectionStats(undefined);
    }
  }

  function currentSpec(
    sort: TrackSort | null | undefined = activePlaylist() ? playlistSort() : settings()?.sort,
    choices = selection(),
    playlist: PlaylistNode | null | undefined = activePlaylist(),
    release: string | null | undefined = openedAlbum(),
  ): ViewSpec_Deserialize {
    return {
      sort: sort ?? undefined,
      ...(playlist && playlist.kind !== "folder"
        ? { source: { kind: "playlist", playlist_id: playlist.id } }
        : release
          ? { source: { kind: "album", key: release } }
          : {}),
      ...(committedSearch && { query: committedSearch }),
      ...(choices.Genre && { genre: choices.Genre.name }),
      ...(choices.Artist?.compilation && { compilation: true }),
      ...(choices.Artist &&
        !choices.Artist.compilation && {
          artist: choices.Artist.name,
          compilation: false,
        }),
      ...(choices.Album && { album: choices.Album.name }),
    };
  }

  function applySearch(value: string) {
    const query = value.trim();
    if (query === committedSearch) return;
    committedSearch = query;
    void loadView().catch(() => reportError("Could not search the music library."));
  }

  function chooseFacet(label: FacetLabel, value: BrowserOption | null) {
    const choices = { ...selection(), [label]: value };
    if (label === "Genre") choices.Artist = null;
    if (label !== "Album") choices.Album = null;
    setSelection(choices);
    void loadView(currentSpec(undefined, choices)).catch(() =>
      reportError("Could not filter the music library."),
    );
  }

  async function refreshPlaylists() {
    const request = ++playlistRequest;
    try {
      const result = await commands.playlistList();
      if (disposed || request !== playlistRequest || result.status !== "ok") return;
      const previous = activePlaylist()?.id;
      setPlaylists(result.data);
      if (previous && !result.data.some((playlist) => playlist.id === previous))
        selectSource("Music");
    } catch {
      // A failed refresh leaves the last available sources in place.
    }
  }

  function selectSource(id: string) {
    if (id === activeSource()) return;
    const playlist = playlists().find((source) => source.id === id);
    const device = devices().some((source) => source.id === id);
    const choices = { Genre: null, Artist: null, Album: null };
    setActiveSource(id);
    setPlaylistSort(undefined);
    setSelection(choices);
    clearTrackSelection();
    setOpenedAlbum(undefined);
    setAlbumSelection(undefined);
    if (id === "Music" && albumsMode()) void refreshAlbums();
    if (!device) {
      const sort = playlist ? null : (settings()?.sort ?? null);
      void loadView(currentSpec(sort, choices, playlist ?? null, null)).catch(() =>
        reportError("Could not open this source."),
      );
    }
  }

  async function refreshAlbums() {
    const request = ++albumRequest;
    try {
      const result = await commands.albumList();
      if (disposed || request !== albumRequest) return;
      if (result.status !== "ok") throw result.error;
      setAlbums(result.data);
    } catch {
      if (!disposed && request === albumRequest) reportError("Could not load albums.");
    }
  }

  function switchAlbumView(showAlbums: boolean) {
    if (activeSource() !== "Music") selectSource("Music");
    setAlbumsMode(showAlbums);
    setOpenedAlbum(undefined);
    setAlbumSelection(undefined);
    clearTrackSelection();
    if (showAlbums) void refreshAlbums();
    else
      void loadView(currentSpec(settings()?.sort ?? null, undefined, null, null)).catch(() =>
        reportError("Could not reopen the song list."),
      );
  }

  function openRelease(album: Album) {
    setAlbumSelection(album.key);
    setOpenedAlbum(album.key);
    clearTrackSelection();
    const choices = { Genre: null, Artist: null, Album: null };
    setSelection(choices);
    void loadView(currentSpec(null, choices, null, album.key)).catch(() =>
      reportError("Could not open this album."),
    );
  }

  async function dropArtwork(path: string, x: number, y: number) {
    if (!document.elementFromPoint(x, y)?.closest('[data-artwork-drop="true"]')) return;
    const release = albumGridVisible() ? albumSelection() : openedAlbum();
    const selection = gridSelection;
    try {
      const target =
        !albumGridVisible() && selection && selection.view === openedView()?.view_id
          ? await commands.viewTrackIds(selection.view, selection.indexes)
          : release
            ? await commands.albumTrackIds(release)
            : undefined;
      if (target?.status !== "ok" || !target.data.length) return;
      const result = await commands.tracksSaveInfo(target.data, {
        cover: { kind: "replace", path },
      });
      if (result.status !== "ok") throw result.error;
      if (result.data.failures.length > 0) {
        reportError(
          `${result.data.saved} saved, ${result.data.failures.length} unchanged. ${result.data.failures[0]?.message ?? "Could not update artwork."}`,
        );
      } else
        setActionNotice(
          `Artwork updated for ${result.data.saved} ${result.data.saved === 1 ? "song" : "songs"}.`,
        );
      if (albumsMode()) void refreshAlbums();
      const selected = selectedRow()?.id;
      if (selected && target.data.includes(selected)) {
        const refreshed = await commands.trackGet(selected);
        if (refreshed.status === "ok" && selectedRow()?.id === selected)
          setSelectedRow(refreshed.data);
      }
    } catch {
      reportError("Could not update artwork for the selected music.");
    }
  }

  async function editPlaylist(edit: PlaylistEdit, fromEditor = false) {
    if (fromEditor) {
      setPlaylistError("");
      setPlaylistBusy(true);
    } else setActionNotice("");
    const failed = (message: string) =>
      fromEditor ? setPlaylistError(message) : setActionNotice(message);
    try {
      const result = await commands.playlistEdit(edit);
      if (result.status === "error") {
        failed(
          result.error.kind === "playlist" ? result.error.message : "Could not edit the playlist.",
        );
        return;
      }
      if (fromEditor) setPlaylistEditor(undefined);
      await refreshPlaylists();
      if (result.data.created) selectSource(result.data.created);
      else void loadView().catch(() => reportError("Could not refresh the playlist."));
    } catch {
      failed("Could not edit the playlist.");
    } finally {
      if (fromEditor) setPlaylistBusy(false);
    }
  }

  function savePlaylist(draft: PlaylistDraft) {
    const edit =
      draft.kind === "create"
        ? { kind: draft.kind, name: draft.name, folder: draft.folder, parent_id: draft.parentId }
        : draft;
    void editPlaylist(edit, true);
  }

  async function managePlaylist(item: PlaylistNode) {
    const request = ++playlistEditorRequest;
    const editor = { id: item.id, name: item.name, folder: item.kind === "folder" };
    setPlaylistError("");
    if (item.kind !== "smart") {
      setPlaylistEditor(editor);
      return;
    }
    try {
      const result = await commands.playlistSmartGet(item.id);
      if (disposed || request !== playlistEditorRequest) return;
      if (result.status === "ok") {
        setPlaylistEditor({ ...editor, rules: result.data });
        return;
      }
    } catch {
      if (disposed || request !== playlistEditorRequest) return;
    }
    setActionNotice("Could not read this smart playlist's rules.");
  }

  function visibleTrackIds(indexes: number[]) {
    const { offset, rows } = visibleRows();
    const tracks = indexes.map((index) => rows[index - offset]?.id);
    return tracks.every((id) => id !== undefined) ? (tracks as string[]) : undefined;
  }

  function trackSelection(indexes: number[]) {
    void loadSelectionStats(indexes);
    dragSelection = undefined;
    const viewId = openedView()?.view_id;
    gridSelection =
      viewId && indexes.length
        ? { view: viewId, indexes: [...indexes].sort((a, b) => a - b) }
        : undefined;
    if (!viewId || indexes.length < 2 || visibleTrackIds(indexes)) return;
    const ordered = [...indexes].sort((a, b) => a - b);
    const request = selectionRequest;
    void commands
      .viewTrackIds(viewId, ordered)
      .then((result) => {
        if (
          !disposed &&
          request === selectionRequest &&
          openedView()?.view_id === viewId &&
          result.status === "ok"
        ) {
          dragSelection = { viewId, key: ordered.join(","), tracks: result.data };
        }
      })
      .catch(() => undefined);
  }

  function clearTrackSelection() {
    trackSelection([]);
    setSelectedRow(undefined);
  }

  async function openGetInfo(viewId: string, indexes: number[]) {
    const request = ++infoRequest;
    if (!indexes.length || infoBusy()) return;
    setInfoError("");
    try {
      const result = await commands.tracksInfo(viewId, indexes);
      if (disposed || request !== infoRequest) return;
      if (result.status === "ok" && result.data.length) {
        setInfoRows(result.data);
        return;
      }
    } catch {
      if (disposed || request !== infoRequest) return;
    }
    reportError("Could not open Get Info for the selected songs.");
  }

  async function editManualDevice(
    id: string,
    edit: Parameters<typeof commands.syncDeviceManualEdit>[1],
  ) {
    try {
      const result = await commands.syncDeviceManualEdit(id, edit);
      if (result.status === "ok") {
        setActionNotice("Music queued for the phone’s next sync.");
        setManualRevision((n) => n + 1);
        return;
      }
      if (result.error.kind === "device_music") {
        reportError(result.error.message);
        return;
      }
    } catch {
      /* Use the shared notice below. */
    }
    reportError("Could not queue music for the phone.");
  }

  async function saveGetInfo(patch: InfoPatch) {
    const rows = infoRows();
    if (infoBusy() || !rows?.length) return;
    setInfoBusy(true);
    setInfoError("");
    try {
      const result = await commands.tracksSaveInfo(
        rows.map(({ id }) => id),
        patch,
      );
      if (result.status === "error") {
        setInfoError(
          result.error.kind === "track_edit" ? result.error.message : "Could not save the changes.",
        );
      } else if (result.data.failures.length) {
        const first = result.data.failures[0];
        setInfoError(
          `${result.data.saved} saved, ${result.data.failures.length} unchanged. ${first?.title ?? "Song"} — ${first?.message ?? "Could not save."}`,
        );
      } else {
        setInfoRows(undefined);
      }
    } catch {
      setInfoError("Could not save the changes.");
    } finally {
      setInfoBusy(false);
    }
  }

  async function chooseInfoCover() {
    try {
      const result = await commands.trackChooseArtwork();
      if (result.status === "ok") return result.data ?? undefined;
    } catch {
      /* Surface the same picker message below. */
    }
    setInfoError("Could not choose an artwork file.");
    return undefined;
  }

  function dragTrackIds(indexes: number[]) {
    const visible = visibleTrackIds(indexes);
    if (visible) return visible;
    if (
      dragSelection?.viewId === openedView()?.view_id &&
      dragSelection?.key === indexes.join(",")
    ) {
      return dragSelection.tracks;
    }
    setActionNotice("This selection is still loading. Try the drag again in a moment.");
  }

  function loadFacets(spec: ViewSpec_Deserialize) {
    const browse = { ...spec, sort: undefined, album: undefined };
    const key = `${currentRevision}:${JSON.stringify(browse)}`;
    if (key === facetRequest) return;
    facetRequest = key;
    void commands
      .browserFacets(browse)
      .then((result) => {
        if (disposed || key !== facetRequest) return;
        if (result.status === "ok") setBrowser(result.data);
        else {
          facetRequest = "";
          setActionNotice("Could not read the column browser.");
        }
      })
      .catch(() => {
        if (!disposed && key === facetRequest) {
          facetRequest = "";
          setActionNotice("Could not read the column browser.");
        }
      });
  }

  function toggleBrowser() {
    const current = settings();
    if (!current) return;
    updateSettings({ browser_visible: !current.browser_visible });
    if (!current.browser_visible) loadFacets(currentSpec());
  }

  async function loadVisible(first: number, end: number) {
    const current = view;
    if (!current || first >= end) return;
    const start = Math.floor(first / LIBRARY_PAGE_SIZE) * LIBRARY_PAGE_SIZE;
    const last = Math.floor((end - 1) / LIBRARY_PAGE_SIZE) * LIBRARY_PAGE_SIZE;
    const key = `${current.view.view_id}:${start}:${last}`;
    if (pageRequest === key) return;
    pageRequest = key;
    const pages = [];
    for (let offset = start; offset <= last; offset += LIBRARY_PAGE_SIZE) {
      pages.push(current.pageFor(offset));
    }
    try {
      const results = await Promise.all(pages);
      if (pageRequest !== key || disposed) return;
      const rows = [];
      for (const result of results) {
        if (result.status === "error") {
          pageRequest = "";
          if (result.error.kind !== "view_expired")
            reportError("Could not read the music library.");
          return;
        }
        rows.push(...result.data);
      }
      setVisibleRows({ offset: start, rows });
    } catch {
      if (pageRequest === key && !disposed) {
        pageRequest = "";
        reportError("Could not read the music library.");
      }
    }
  }

  async function trackAction(
    action: () => ReturnType<typeof commands.playView>,
    errorMessage: string,
  ) {
    setActionNotice("");
    try {
      if ((await action()).status === "error") setActionNotice(errorMessage);
    } catch {
      setActionNotice(errorMessage);
    }
  }

  function playIndex(index: number) {
    const current = view;
    if (current && index < current.view.count) {
      setActionNotice("");
      void commands
        .playView(current.view.view_id, index)
        .then((result) => {
          if (result.status === "ok") return;
          if (result.error.kind === "missing_track") {
            setLocateError("");
            setMissing({ id: result.error.id, stage: "locate" });
            return;
          }
          reportError("Could not play this track.");
        })
        .catch(() => reportError("Could not play this track."));
    }
  }

  async function tryLocate() {
    const current = missing();
    if (!current || locateBusy()) return;
    setLocateError("");
    setLocateBusy(true);
    try {
      if (current.stage === "locate") {
        const result = await commands.trackLocate(current.id);
        if (result.status === "error") throw result.error;
        if (result.data) setMissing({ ...current, stage: "search" });
      } else {
        const result = await commands.trackLocateNeighbors(current.id);
        if (result.status === "error") throw result.error;
        setMissing(undefined);
        setActionNotice(
          result.data
            ? `Recovered ${result.data} other ${result.data === 1 ? "song" : "songs"}.`
            : "No other missing songs matched files in this folder.",
        );
      }
    } catch (error) {
      setLocateError(
        typeof error === "object" &&
          error !== null &&
          "kind" in error &&
          error.kind === "locate_track" &&
          "message" in error &&
          typeof error.message === "string"
          ? error.message
          : "Could not locate the original file.",
      );
    } finally {
      setLocateBusy(false);
    }
  }

  function togglePlaying(index = 0) {
    if (player()?.track_id) {
      void trackAction(commands.playerToggle, "Could not change playback.");
    } else {
      playIndex(index);
    }
  }

  function controlPlayer(action: PlayerAction) {
    void trackAction(() => commands.playerControl(action), "Could not change playback.");
  }

  async function removeTracks(viewId: string, indexes: number[], trash: boolean) {
    setActionNotice("");
    try {
      const result = await commands.tracksRemove(viewId, indexes, trash);
      if (result.status === "error") {
        setActionNotice("Could not remove the selected tracks.");
      } else {
        setSelectedRow(undefined);
        if (result.data.trash_errors > 0) {
          const count = result.data.trash_errors;
          setActionNotice(
            `${count.toLocaleString()} ${count === 1 ? "file" : "files"} could not be moved to Trash.`,
          );
        }
      }
    } catch {
      setActionNotice("Could not remove the selected tracks.");
    }
  }

  async function updateImportSettings(
    action: () => ReturnType<typeof commands.importAddWatch>,
    errorMessage: string,
  ) {
    setPreferenceBusy(true);
    setPreferenceError("");
    try {
      const result = await action();
      if (result.status === "ok") {
        if (result.data) setImportSettings(result.data);
      } else setPreferenceError(errorMessage);
    } catch {
      setPreferenceError(errorMessage);
    } finally {
      setPreferenceBusy(false);
    }
  }

  async function updateSync(
    action: () => ReturnType<typeof commands.syncStatusGet>,
    errorMessage: string,
  ) {
    setPreferenceBusy(true);
    setPreferenceError("");
    try {
      const result = await action();
      if (result.status === "ok") setSyncStatus(result.data);
      else setPreferenceError(errorMessage);
    } catch {
      setPreferenceError(errorMessage);
    } finally {
      setPreferenceBusy(false);
    }
  }

  let presencePoll: ReturnType<typeof setInterval> | undefined;
  let checkingPresence = false;
  let presenceGeneration = 0;
  async function refreshPresence() {
    if (checkingPresence) return;
    checkingPresence = true;
    const observedGeneration = presenceGeneration;
    try {
      const result = await commands.syncDevicesOnline();
      if (disposed || observedGeneration !== presenceGeneration || result.status !== "ok") return;
      const next = new Set(result.data);
      setOnlineDevices((current) =>
        current.size === next.size && [...next].every((id) => current.has(id)) ? current : next,
      );
    } catch {
      // A transient status error doesn't disconnect phones.
    } finally {
      checkingPresence = false;
    }
  }

  async function disconnectDevice(id: string) {
    try {
      const result = await commands.syncDeviceDisconnect(id);
      if (result.status !== "ok") throw result.error;
      presenceGeneration += 1;
      setOnlineDevices((current) => {
        const next = new Set(current);
        next.delete(id);
        return next;
      });
    } catch {
      setActionNotice("Could not disconnect this phone.");
    }
  }

  async function refreshDevices() {
    try {
      const result = await commands.syncDevicesList();
      if (!disposed && result.status === "ok") setDevices(result.data);
    } catch {
      // The Devices group stays as it was.
    }
  }

  async function startPairing() {
    setPairedName(undefined);
    setPairingError(undefined);
    try {
      const result = await commands.syncPairBegin();
      if (disposed) return;
      if (result.status === "ok") {
        if (!result.data) {
          const status = await commands.syncStatusGet();
          setPairingError(
            status.status === "ok" && status.data.error
              ? `Wi-Fi sync could not start: ${status.data.error}`
              : undefined,
          );
        }
        setPairing(result.data);
        void updateSync(commands.syncStatusGet, "Could not read Wi-Fi sync preferences.");
        void refreshDevices();
      } else {
        setPairingError("Could not start pairing.");
        setPairing(null);
      }
    } catch {
      setPairingError("Could not start pairing.");
      setPairing(null);
    }
  }

  function closePairing() {
    if (!pairedName()) {
      void commands.syncPairCancel().then(
        () => updateSync(commands.syncStatusGet, "Could not read Wi-Fi sync preferences."),
        () => undefined,
      );
    }
    setPairing(undefined);
    setPairedName(undefined);
  }

  async function forgetDevice(id: string) {
    try {
      const result = await commands.syncDeviceForget(id);
      if (result.status === "error") setPreferenceError("Could not forget this phone.");
    } catch {
      setPreferenceError("Could not forget this phone.");
    }
    await refreshDevices();
  }

  const scanProgress = () => {
    const update = scan();
    return update?.state === "scanning" ? update.progress : undefined;
  };
  const scanNotice = () => {
    const update = scan();
    if (update?.state === "failed") return "Could not import music.";
    if (update?.state !== "finished") return "";
    const messages = [];
    if (update.duplicates === 1) messages.push("Duplicate found");
    if (update.duplicates > 1)
      messages.push(`Duplicates found (${update.duplicates.toLocaleString()})`);
    if (update.errors > 0) {
      messages.push(
        `${update.errors.toLocaleString()} ${update.errors === 1 ? "item" : "items"} could not be imported`,
      );
    }
    return messages.join(" · ");
  };

  async function loadView(spec = currentSpec()) {
    const request = ++generation;
    const result = await openLibraryPages(spec);
    if (result.status === "error") {
      if (request === generation) reportError("Could not open the music library.");
      return;
    }
    if (request !== generation) {
      result.data.close();
      return;
    }
    view?.close();
    view = result.data;
    currentRevision = result.data.view.revision;
    pageRequest = "";
    setVisibleRows({ offset: 0, rows: [] });
    setTrackScrollKey(JSON.stringify(spec));
    setOpenedView(result.data.view);
    selectionRequest += 1;
    setSelectionStats(undefined);
    setSummaryMessage("");
    if (settings()?.browser_visible ?? true) loadFacets(spec);
  }

  createEffect(
    () => undefined,
    () => {
      const initialize = async () => {
        const transport = new Channel<PlayerEvent_Deserialize>();
        transport.onmessage = (update) => {
          if (disposed) return;
          setPlayer(update);
          if (update.error) setActionNotice("Could not play the track.");
        };
        void commands.subscribePlayer(transport).catch(() => {
          if (!disposed) setActionNotice("Could not read playback state.");
        });
        const progress = new Channel<SyncProgress_Deserialize>();
        progress.onmessage = (update) => {
          if (disposed) return;
          // Storage arrives at begin, and last synced changes at commit.
          const previous = syncProgress();
          if (
            previous?.device_id !== update.device_id ||
            update.stage === "preparing" ||
            (update.stage === "complete" && previous?.stage !== "complete")
          ) {
            void refreshDevices();
          }
          setSyncProgress(update);
        };
        void commands.subscribeSync(progress).catch(() => undefined);
        void refreshPresence();
        presencePoll = setInterval(() => void refreshPresence(), 2_000);
        const updates = new Channel<ScanUpdate>();
        updates.onmessage = (update) => {
          if (!disposed) setScan(update);
        };
        void commands
          .subscribeScan(updates)
          .then((result) => {
            if (!disposed && result.status === "error") setScan({ state: "failed" });
          })
          .catch(() => {
            if (!disposed) setScan({ state: "failed" });
          });
        void updateImportSettings(
          commands.importSettingsGet,
          "Could not read library preferences.",
        );
        void updateSync(commands.syncStatusGet, "Could not read Wi-Fi sync preferences.");
        // Paired phones are listed under Devices from the start, not only after pairing.
        void refreshDevices();
        void refreshPlaylists();
        const loaded = await commands.windowSettingsGet();
        if (disposed) return;
        if (loaded.status === "error") {
          reportError("Could not read window settings.");
          return;
        }
        setSettings(loaded.data);
        const stop = await events.libraryChanged.listen(() => {
          void refreshPlaylists();
          if (albumsMode()) void refreshAlbums();
          void loadView().catch(() => reportError("Could not refresh the music library."));
        });
        if (disposed) {
          stop();
          return;
        }
        stopLibraryEvents = stop;
        const stopBrowse = await events.toggleColumnBrowser.listen(toggleBrowser);
        if (disposed) {
          stopBrowse();
          return;
        }
        stopBrowserEvents = stopBrowse;
        const stopPaired = await events.devicePaired.listen((event) => {
          setPairedName(event.payload.name);
          void refreshDevices();
          void updateSync(commands.syncStatusGet, "Could not read Wi-Fi sync preferences.");
        });
        if (disposed) {
          stopPaired();
          return;
        }
        stopPairEvents = stopPaired;
        const stopAlbums = await events.switchAlbumView.listen(({ payload }) =>
          switchAlbumView(payload.albums),
        );
        if (disposed) {
          stopAlbums();
          return;
        }
        stopAlbumEvents = stopAlbums;
        const stopArtwork = await events.artworkDropped.listen(({ payload }) => {
          if (typeof payload.x === "number" && typeof payload.y === "number")
            void dropArtwork(payload.path, payload.x, payload.y);
        });
        if (disposed) {
          stopArtwork();
          return;
        }
        stopArtworkEvents = stopArtwork;
        await loadView();
      };
      void initialize().catch(() => reportError("Could not open the music library."));
    },
  );

  createEffect(
    () => player()?.track_id,
    (id) => {
      if (!id) return;
      void commands
        .trackGet(id)
        .then((result) => {
          if (!disposed && player()?.track_id === id && result.status === "ok") {
            setPlayingTrack(result.data);
          }
        })
        .catch(() => {
          if (!disposed) setActionNotice("Could not read the playing track.");
        });
    },
  );

  createEffect(
    () => settings()?.theme,
    (theme) => {
      if (theme && theme !== "system") document.documentElement.dataset.theme = theme;
      else delete document.documentElement.dataset.theme;
    },
  );

  onCleanup(() => {
    disposed = true;
    generation += 1;
    view?.close();
    stopLibraryEvents?.();
    stopBrowserEvents?.();
    stopPairEvents?.();
    stopAlbumEvents?.();
    stopArtworkEvents?.();
    clearTimeout(searchTimer);
    clearInterval(presencePoll);
    document.removeEventListener("keydown", searchShortcut);
  });

  function searchShortcut(event: KeyboardEvent) {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
      event.preventDefault();
      document.getElementById("library-search")?.focus();
    }
    if (
      (event.ctrlKey || event.metaKey) &&
      event.key.toLowerCase() === "i" &&
      !event.altKey &&
      gridSelection &&
      gridSelection.view === openedView()?.view_id &&
      !activeDevice() &&
      !infoRows() &&
      playlistEditor() === undefined &&
      pairing() === undefined
    ) {
      event.preventDefault();
      void openGetInfo(gridSelection.view, gridSelection.indexes);
    }
  }
  document.addEventListener("keydown", searchShortcut);

  const updateSettings = (patch: Partial<WindowSettings_Serialize>) => {
    const current = settings();
    if (!current) return;
    const next = { ...current, ...patch };
    setSettings(next);
    saves = saves
      .then(async () => {
        if ((await commands.windowSettingsSave(next)).status === "error") {
          reportError("Could not save window settings.");
        }
      })
      .catch(() => reportError("Could not save window settings."));
  };

  const updateColumn = (column: TrackColumn, patch: { width?: number; visible?: boolean }) => {
    const columns = settings()?.columns ?? [];
    const old = columns.find((item) => item.column === column);
    updateSettings({
      columns: [
        ...columns.filter((item) => item.column !== column),
        {
          column,
          visible: patch.visible ?? old?.visible ?? true,
          width: patch.width ?? old?.width ?? null,
        },
      ],
    });
  };

  const displayRows = createMemo(() => visibleRows().rows.map(displayTrack));
  const nowPlaying = () => {
    const row = playingTrack();
    return row && row.id === player()?.track_id ? displayTrack(row) : undefined;
  };
  const selectedArtwork = () => {
    const id = albumGridVisible()
      ? focusedAlbum()?.artwork_id
      : (selectedRow()?.artwork_id ?? focusedAlbum()?.artwork_id);
    return id ? artUrl(id, 300) : undefined;
  };
  const artworkTrack = () => {
    const row = selectedRow();
    return row ? displayTrack(row) : undefined;
  };

  return (
    <>
      <LibraryWindow
        tracks={[]}
        trackCount={openedView()?.count ?? 0}
        trackViewId={openedView()?.view_id}
        trackScrollKey={trackScrollKey()}
        trackAt={(index) => displayRows()[index - visibleRows().offset]}
        onTrackWindow={(first, end) => void loadVisible(first, end)}
        onSelectionChange={trackSelection}
        onGetInfo={(id, indexes) => void openGetInfo(id, indexes)}
        dragTrackIds={dragTrackIds}
        onPlayIndex={playIndex}
        onToggleTrackPlayback={togglePlaying}
        onRevealTrack={(track) =>
          void trackAction(
            () => commands.trackReveal(track.id),
            "Could not show this track in File Manager.",
          )
        }
        onTrackChecked={(track, checked) =>
          void trackAction(
            () => commands.trackSetChecked(track.id, checked),
            "Could not update sync selection.",
          )
        }
        playlistView={!!activePlaylist()}
        onRemoveTracks={
          activePlaylist()?.kind === "manual" || activePlaylist()?.kind === "otg"
            ? (view_id, indexes) => void editPlaylist({ kind: "remove", view_id, indexes })
            : activePlaylist()
              ? undefined
              : (...selection) => void removeTracks(...selection)
        }
        onReorderPlaylist={
          (activePlaylist()?.kind === "manual" || activePlaylist()?.kind === "otg") &&
          !playlistSort() &&
          !search().trim() &&
          !Object.values(selection()).some(Boolean)
            ? (view_id, indexes, before) =>
                void editPlaylist({ kind: "reorder", view_id, indexes, before: before ?? null })
            : undefined
        }
        selectedId={selectedRow()?.id ?? ""}
        sources={sources()}
        activeSource={activeSource()}
        onDisconnectDevice={(id) => void disconnectDevice(id)}
        onSource={selectSource}
        content={() => {
          if (albumGridVisible())
            return (
              <AlbumGrid
                albums={albums().filter((album) =>
                  `${album.title} ${album.artist ?? ""}`
                    .toLocaleLowerCase()
                    .includes(search().trim().toLocaleLowerCase()),
                )}
                selected={albumSelection()}
                onSelect={(album) => setAlbumSelection(album.key)}
                onOpen={openRelease}
              />
            );
          const source = activePlaylist();
          if (source?.kind === "folder") {
            return (
              <section class="playlist-folder-view">
                <h2>{source.name}</h2>
                <p>Choose a playlist in this folder.</p>
              </section>
            );
          }
          const device = activeDevice();
          return device ? (
            <SyncView
              device={device}
              progress={syncProgress()}
              controls
              online={onlineDevices().has(device.id)}
              manualRevision={manualRevision()}
            />
          ) : undefined;
        }}
        facets={facetLabels.map((label, index) => ({
          label,
          values: [browser().genres, browser().artists, browser().albums][index] ?? [],
          active: selection()[label],
        }))}
        onFacet={chooseFacet}
        searchQuery={search()}
        onSearch={(query) => {
          setSearch(query);
          clearTimeout(searchTimer);
          searchTimer = setTimeout(() => applySearch(query), 80);
        }}
        onClearSearch={() => {
          setSearch("");
          clearTimeout(searchTimer);
          applySearch("");
        }}
        track={nowPlaying()}
        playing={player()?.state === "playing"}
        position={Math.floor((player()?.position_ms ?? 0) / 1_000)}
        onTogglePlaying={() => togglePlaying()}
        onPrevious={player()?.track_id ? () => controlPlayer({ kind: "previous" }) : undefined}
        onNext={player()?.track_id ? () => controlPlayer({ kind: "next" }) : undefined}
        onPosition={(seconds) => controlPlayer({ kind: "seek", position_ms: seconds * 1_000 })}
        volume={player()?.volume_percent ?? 65}
        onVolume={(percent) => controlPlayer({ kind: "volume", percent })}
        artwork={selectedArtwork()}
        artworkTrack={artworkTrack()}
        artworkCaption={
          focusedAlbum() && !selectedRow()
            ? { album: focusedAlbum()?.title, artist: focusedAlbum()?.artist ?? undefined }
            : undefined
        }
        artworkDropTarget={!activeDevice() && !!(selectedRow() || albumSelection())}
        albumBack={openedAlbum() ? () => switchAlbumView(true) : undefined}
        albumView={albumsMode()}
        onAlbumView={switchAlbumView}
        showArtwork={settings()?.artwork_visible ?? true}
        showBrowser={settings()?.browser_visible ?? true}
        theme={settings()?.theme ?? "system"}
        showSystemTheme
        scanProgress={scanProgress()}
        importNotice={[scanNotice(), actionNotice()].filter(Boolean).join(" · ")}
        importSettings={importSettings()}
        syncStatus={syncStatus()}
        devices={devices()}
        onForgetDevice={(id) => void forgetDevice(id)}
        onSyncEnabled={(enabled) =>
          void updateSync(
            () => commands.syncSetEnabled(enabled),
            enabled ? "Could not turn on Wi-Fi sync." : "Could not turn off Wi-Fi sync.",
          )
        }
        onSyncFixedPort={(port) =>
          void updateSync(
            () => commands.syncSetFixedPort(port),
            "Could not save the Wi-Fi sync port.",
          )
        }
        preferenceBusy={preferenceBusy()}
        preferenceError={preferenceError()}
        onAddFolder={() => {
          void commands
            .importChooseFolder()
            .then((result) => {
              if (result.status === "error") setScan({ state: "failed" });
            })
            .catch(() => setScan({ state: "failed" }));
        }}
        onCopyFiles={(copyFiles) =>
          void updateImportSettings(
            () => commands.importSetCopy(copyFiles),
            "Could not save the copy preference.",
          )
        }
        onOrganizeMedia={(enabled) =>
          void updateImportSettings(
            () => commands.importSetOrganize(enabled),
            "Could not save the organization preference.",
          )
        }
        onWatchFolder={() =>
          void updateImportSettings(commands.importAddWatch, "Could not watch this folder.")
        }
        onRemoveWatch={(path) =>
          void updateImportSettings(
            () => commands.importRemoveWatch(path),
            "Could not remove this watched folder.",
          )
        }
        sort={activePlaylist() ? playlistSort() : settings()?.sort}
        columnPreferences={settings()?.columns}
        sidebarWidth={settings()?.sidebar_width}
        browserHeight={settings()?.browser_height}
        onSidebarResize={(width) =>
          updateSettings({ sidebar_width: Math.max(150, Math.min(400, width)) })
        }
        onBrowserResize={(height) =>
          updateSettings({ browser_height: Math.max(96, Math.min(440, height)) })
        }
        onColumnResize={(column, width) =>
          updateColumn(column, { width: Math.max(36, Math.min(800, width)) })
        }
        onColumnVisibility={(column, visible) => updateColumn(column, { visible })}
        summary={summary()}
        onSelect={(track) => setSelectedRow(visibleRows().rows.find((row) => row.id === track.id))}
        onSort={(sort) => {
          if (activePlaylist()) setPlaylistSort(sort);
          else updateSettings({ sort });
          void loadView(currentSpec(sort)).catch(() =>
            reportError("Could not sort the music library."),
          );
        }}
        onToggleArtwork={() => updateSettings({ artwork_visible: !settings()?.artwork_visible })}
        onToggleBrowser={toggleBrowser}
        onTheme={(theme) => updateSettings({ theme })}
      />
      <PlaylistDialog
        editor={playlistEditor()}
        folders={playlistSources()
          .filter(({ item }) => item.kind === "folder")
          .map(({ item, depth }) => ({ id: item.id, name: `${"— ".repeat(depth)}${item.name}` }))}
        activeFolder={activePlaylist()?.kind === "folder" ? activePlaylist()?.id : undefined}
        error={playlistError()}
        busy={playlistBusy()}
        onSave={savePlaylist}
        onClose={() => setPlaylistEditor(undefined)}
      />
      <PairingSheet
        sheet={pairing()}
        pairedName={pairedName()}
        error={pairingError()}
        onNewCode={() => void startPairing()}
        onClose={closePairing}
      />
      <GetInfo
        rows={infoRows()}
        busy={infoBusy()}
        error={infoError()}
        close={() => {
          infoRequest += 1;
          setInfoRows(undefined);
        }}
        chooseCover={chooseInfoCover}
        save={(patch) => void saveGetInfo(patch)}
      />
      <MissingTrack
        stage={missing()?.stage}
        busy={locateBusy()}
        error={locateError()}
        close={() => setMissing(undefined)}
        proceed={() => void tryLocate()}
      />
    </>
  );
}
