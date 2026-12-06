import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  BrowserOption,
  ImportSettings,
  PairedDevice_Serialize,
  ScanProgress,
  SyncStatus_Serialize,
  WindowTheme,
} from "../bindings";
import { ColumnBrowser, type Facet, type FacetLabel } from "./ColumnBrowser";
import { formatTrackTime, ResizeHandle } from "./controls";
import { Icon, type IconName } from "./Icon";
import { playlistSourceMime, playlistTrackMime, readPlaylistDrag } from "./playlistDrag";
import {
  defaultColumnVisible,
  type Track,
  type TrackTableProps,
  trackColumns,
  VirtualTable,
} from "./VirtualTable";
import "./library.css";

export type { Track } from "./VirtualTable";

export interface SourceGroup {
  label: string;
  sources: readonly {
    id?: string;
    name: string;
    icon: IconName;
    eject?: boolean;
    online?: boolean;
    depth?: number;
    manage?: () => void;
    dropTracks?: (tracks: string[]) => void;
    dropPlaylist?: (id: string) => void;
    dragPlaylist?: boolean;
  }[];
  /** An optional command shown after the group's sources, such as "Pair a Phone…". */
  action?: { label: string; icon: IconName; run: () => void };
  orderAction?: { label: string; icon: IconName; run: () => void };
}

export type Theme = "light" | "dark";

interface WindowProps extends TrackTableProps {
  artworkTrack?: Track;
  artworkCaption?: { album?: string; artist?: string };
  artworkDropTarget?: boolean;
  albumBack?: () => void;
  albumView?: boolean;
  onAlbumView?: (show: boolean) => void;
  sources: readonly SourceGroup[];
  onDisconnectDevice?: (id: string) => void;
  activeSource: string;
  /** Replaces the browser and track list, for example a phone's sync view. */
  content?: () => JSX.Element;
  facets: readonly Facet[];
  playing: boolean;
  position: number;
  volume: number;
  artwork?: string;
  showArtwork: boolean;
  showBrowser: boolean;
  theme: WindowTheme;
  showSystemTheme?: boolean;
  scanProgress?: ScanProgress;
  importNotice?: string;
  importSettings?: ImportSettings;
  syncStatus?: SyncStatus_Serialize;
  onSyncEnabled?: (enabled: boolean) => void;
  onSyncFixedPort?: (port: number | null) => void;
  devices?: readonly PairedDevice_Serialize[];
  onForgetDevice?: (id: string) => void;
  preferenceBusy?: boolean;
  preferenceError?: string;
  onAddFolder?: () => void;
  onCopyFiles?: (enabled: boolean) => void;
  onOrganizeMedia?: (enabled: boolean) => void;
  onWatchFolder?: () => void;
  onRemoveWatch?: (path: string) => void;
  sidebarWidth?: number | null;
  browserHeight?: number | null;
  onSidebarResize?: (width: number) => void;
  onBrowserResize?: (height: number) => void;
  summary: string;
  onSource?: (source: string) => void;
  onFacet?: (label: FacetLabel, value: BrowserOption | null) => void;
  onTogglePlaying?: () => void;
  onPrevious?: () => void;
  onNext?: () => void;
  onPosition?: (seconds: number) => void;
  onVolume?: (level: number) => void;
  searchQuery?: string;
  onSearch?: (query: string) => void;
  onClearSearch?: () => void;
  onToggleArtwork: () => void;
  onToggleBrowser: () => void;
  onTheme: (theme: WindowTheme) => void;
}

function Transport(props: WindowProps) {
  const [volumeDraft, setVolumeDraft] = createSignal<number>();
  const volume = () => volumeDraft() ?? props.volume;
  return (
    <section class="transport" aria-label="Playback controls">
      <div class="transport-buttons">
        <button
          type="button"
          class="control"
          aria-label="Previous track"
          disabled={!props.onPrevious}
          onClick={() => props.onPrevious?.()}
        >
          <Icon name="previous" solid />
        </button>
        <button
          type="button"
          class="control play-control"
          aria-label={props.playing ? "Pause" : "Play"}
          disabled={!props.onTogglePlaying}
          onClick={props.onTogglePlaying}
        >
          <Icon name={props.playing ? "pause" : "play"} solid />
        </button>
        <button
          type="button"
          class="control"
          aria-label="Next track"
          disabled={!props.onNext}
          onClick={() => props.onNext?.()}
        >
          <Icon name="next" solid />
        </button>
      </div>
      <label class="volume">
        <Icon name="speaker" />
        <input
          type="range"
          aria-label="Volume"
          disabled={!props.onVolume}
          value={volume()}
          style={{ "--range-progress": `${volume()}%` }}
          onInput={(event) => setVolumeDraft(event.currentTarget.valueAsNumber)}
          onChange={(event) => {
            props.onVolume?.(event.currentTarget.valueAsNumber);
            setVolumeDraft(undefined);
          }}
        />
      </label>
    </section>
  );
}

function PlaybackDisplay(props: WindowProps) {
  const [seekDraft, setSeekDraft] = createSignal<number>();
  const position = () => seekDraft() ?? props.position;
  return (
    <section class="playback-display" aria-label={props.scanProgress ? "Import" : "Now playing"}>
      <div class="display-badge" aria-hidden="true">
        <Icon name="wave" />
      </div>
      <div class="display-body">
        <Show
          when={props.scanProgress}
          fallback={
            <>
              <div class="display-track">
                <strong title={props.track?.name}>{props.track?.name ?? "No track playing"}</strong>
                <Show when={props.track}>
                  {(track) => (
                    <span title={`${track().artist} · ${track().album}`}>
                      {track().artist} · {track().album}
                    </span>
                  )}
                </Show>
              </div>
              <div class="display-progress">
                <span>{formatTrackTime(position())}</span>
                <input
                  type="range"
                  min={0}
                  max={props.track?.seconds || 1}
                  disabled={!props.onPosition || !props.track}
                  value={position()}
                  style={{
                    "--range-progress": `${(100 * position()) / (props.track?.seconds || 1)}%`,
                  }}
                  aria-label="Playback position"
                  onInput={(event) => setSeekDraft(event.currentTarget.valueAsNumber)}
                  onChange={(event) => {
                    props.onPosition?.(event.currentTarget.valueAsNumber);
                    setSeekDraft(undefined);
                  }}
                />
                <span>{formatTrackTime(props.track?.seconds ?? 0)}</span>
              </div>
            </>
          }
        >
          {(progress) => (
            <>
              <div class="display-track" role="status">
                <strong>
                  {progress().total_estimate > 0
                    ? `Importing ${progress().scanned.toLocaleString()} of ${progress().total_estimate.toLocaleString()}`
                    : "Importing…"}
                </strong>
              </div>
              <progress
                class="import-progress"
                aria-label="Import progress"
                max={Math.max(1, progress().total_estimate)}
                value={progress().total_estimate > 0 ? progress().scanned : undefined}
              />
            </>
          )}
        </Show>
      </div>
    </section>
  );
}

function Toolbar(props: WindowProps) {
  return (
    <header class="library-toolbar">
      <Transport {...props} />
      <PlaybackDisplay {...props} />
      <div class="library-tools">
        <label class="library-search">
          <Icon name="search" />
          <input
            type="search"
            id="library-search"
            value={props.searchQuery}
            aria-label="Search library"
            placeholder="Search library"
            onInput={(event) => props.onSearch?.(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape" && props.onClearSearch) {
                props.onClearSearch();
                event.preventDefault();
              }
            }}
          />
        </label>
        <button
          type="button"
          class="control"
          aria-pressed={props.showBrowser ? "true" : "false"}
          onClick={props.onToggleBrowser}
        >
          <Icon name="browse" />
          Browse
        </button>
      </div>
    </header>
  );
}

function SourceList(props: WindowProps) {
  return (
    <aside class="library-sidebar" aria-label="Library sidebar">
      <nav class="source-navigation" aria-label="Sources">
        <For each={props.sources}>
          {(group) => (
            <section class="source-group" aria-label={group.label}>
              <h2>{group.label}</h2>
              <ul>
                <For each={group.sources}>
                  {(source) => (
                    <li
                      class={{
                        "source-item": true,
                        "source-device": source.eject,
                        "source-playlist": !!source.manage,
                      }}
                      style={
                        source.depth
                          ? { "padding-inline-start": `${source.depth * 12}px` }
                          : undefined
                      }
                      onDragOver={(event) => {
                        if (
                          (source.dropTracks &&
                            event.dataTransfer?.types.includes(playlistTrackMime)) ||
                          (source.dropPlaylist &&
                            event.dataTransfer?.types.includes(playlistSourceMime))
                        ) {
                          event.preventDefault();
                          event.dataTransfer.dropEffect = "copy";
                        }
                      }}
                      onDrop={(event) => {
                        const payload = readPlaylistDrag(event.dataTransfer);
                        if (source.dropTracks && payload) {
                          event.preventDefault();
                          source.dropTracks(payload.tracks);
                        } else if (source.dropPlaylist) {
                          const id = event.dataTransfer?.getData(playlistSourceMime);
                          if (id) {
                            event.preventDefault();
                            source.dropPlaylist(id);
                          }
                        }
                      }}
                    >
                      <button
                        type="button"
                        class="source-button"
                        draggable={source.dragPlaylist ? "true" : undefined}
                        onDragStart={(event) => {
                          if (source.dragPlaylist && source.id && event.dataTransfer) {
                            event.dataTransfer.setData(playlistSourceMime, source.id);
                            event.dataTransfer.effectAllowed = "copy";
                          }
                        }}
                        aria-current={
                          props.activeSource === (source.id ?? source.name) ? "true" : undefined
                        }
                        onClick={() => props.onSource?.(source.id ?? source.name)}
                      >
                        <Icon name={source.icon} /> <span class="source-name">{source.name}</span>
                      </button>
                      <Show when={source.manage}>
                        {(manage) => (
                          <button
                            class="eject-button playlist-manage"
                            type="button"
                            aria-label={`Manage ${source.name}`}
                            title="Manage playlist"
                            onClick={() => manage()()}
                          >
                            <Icon name="settings" />
                          </button>
                        )}
                      </Show>
                      <Show when={source.eject}>
                        <span
                          class={
                            source.online ? "device-presence device-online" : "device-presence"
                          }
                          aria-label={`${source.name}: ${source.online ? "Online" : "Offline"}`}
                          role="img"
                          title={source.online ? "Online" : "Offline"}
                        />
                        <button
                          type="button"
                          class="eject-button"
                          aria-label={`Disconnect ${source.name}`}
                          title="Disconnect"
                          disabled={!source.online || !props.onDisconnectDevice}
                          onClick={() => props.onDisconnectDevice?.(source.id ?? source.name)}
                        >
                          <Icon name="eject" />
                        </button>
                      </Show>
                    </li>
                  )}
                </For>
                <Show when={group.action}>
                  {(action) => (
                    <li class="source-item">
                      <button
                        type="button"
                        class="source-button source-action"
                        onClick={() => action().run()}
                      >
                        <Icon name={action().icon} /> <span>{action().label}</span>
                      </button>
                    </li>
                  )}
                </Show>
                <Show when={group.orderAction}>
                  {(action) => (
                    <li class="source-item">
                      <button
                        type="button"
                        class="source-button source-action"
                        onClick={() => action().run()}
                      >
                        <Icon name={action().icon} /> <span>{action().label}</span>
                      </button>
                    </li>
                  )}
                </Show>
              </ul>
            </section>
          )}
        </For>
      </nav>
      <Show when={props.showArtwork && (props.artwork || props.artworkDropTarget)}>
        <figure class="album-art" data-artwork-drop={props.artworkDropTarget ? "true" : undefined}>
          <Show when={props.artwork} fallback={<p class="artwork-drop-empty">Drop artwork here</p>}>
            {(artwork) => <img src={artwork()} alt="" />}
          </Show>
          <figcaption>
            <strong>{(props.artworkCaption ?? props.artworkTrack ?? props.track)?.album}</strong>
            <span>{(props.artworkCaption ?? props.artworkTrack ?? props.track)?.artist}</span>
          </figcaption>
        </figure>
      </Show>
      <Show when={props.onSidebarResize}>
        {(resize) => <ResizeHandle axis="x" label="Resize sidebar" onResize={resize()} />}
      </Show>
    </aside>
  );
}

function StatusBar(props: WindowProps) {
  return (
    <footer class="library-status">
      <section class="library-actions" aria-label="Library controls">
        <button
          type="button"
          class="control"
          aria-label="Add folder"
          onClick={props.onAddFolder}
          disabled={!props.onAddFolder}
        >
          <Icon name="add" />
        </button>
        <button type="button" class="control" aria-label="Sync" disabled>
          <Icon name="sync" />
        </button>
        <button type="button" class="control" aria-label="Rescan library" disabled>
          <Icon name="refresh" />
        </button>
        <button
          type="button"
          class="control"
          aria-label="Show album artwork"
          aria-pressed={props.showArtwork ? "true" : "false"}
          onClick={props.onToggleArtwork}
        >
          <Icon name="art" />
        </button>
      </section>
      <span class="library-summary" role="status">
        {props.summary}
        <Show when={props.importNotice}>{(notice) => <> · {notice()}</>}</Show>
      </span>
      <details class="appearance">
        <summary
          class="control"
          aria-label={props.onWatchFolder ? "Preferences" : "Appearance"}
          title={props.onWatchFolder ? "Preferences" : "Appearance"}
        >
          <Icon name="settings" />
        </summary>
        <div class="appearance-options">
          <Show when={props.onAlbumView}>
            <button
              type="button"
              class="control"
              onClick={() => props.onAlbumView?.(!props.albumView)}
            >
              {props.albumView ? "View as Songs" : "View as Albums"}
            </button>
          </Show>
          <section class="theme-options" aria-label="Theme">
            <Show when={props.showSystemTheme}>
              <button
                type="button"
                aria-pressed={props.theme === "system" ? "true" : "false"}
                onClick={() => props.onTheme("system")}
              >
                System
              </button>
            </Show>
            <button
              type="button"
              aria-pressed={props.theme === "light" ? "true" : "false"}
              onClick={() => props.onTheme("light")}
            >
              Light
            </button>
            <button
              type="button"
              aria-pressed={props.theme === "dark" ? "true" : "false"}
              onClick={() => props.onTheme("dark")}
            >
              Dark
            </button>
          </section>
          <Show when={props.onColumnVisibility}>
            {(visible) => (
              <fieldset class="column-options">
                <legend>Columns</legend>
                <For each={trackColumns}>
                  {(column) => (
                    <label>
                      <input
                        type="checkbox"
                        checked={
                          props.columnPreferences?.find((item) => item.column === column.key)
                            ?.visible ?? defaultColumnVisible(column)
                        }
                        onChange={(event) => visible()(column.key, event.currentTarget.checked)}
                      />
                      {column.label}
                    </label>
                  )}
                </For>
              </fieldset>
            )}
          </Show>
          <Show when={props.onWatchFolder}>
            <fieldset class="import-options" disabled={props.preferenceBusy}>
              <legend>Library</legend>
              <label class="copy-files">
                <input
                  type="checkbox"
                  checked={props.importSettings?.copy_files ?? false}
                  disabled={!props.importSettings}
                  onChange={(event) => {
                    const enabled = event.currentTarget.checked;
                    event.currentTarget.checked = props.importSettings?.copy_files ?? false;
                    props.onCopyFiles?.(enabled);
                  }}
                />
                Copy files to MyTunes Media folder when adding
              </label>
              <Show when={props.onOrganizeMedia}>
                <label class="copy-files">
                  <input
                    type="checkbox"
                    checked={props.importSettings?.organize_media ?? false}
                    disabled={!props.importSettings}
                    onChange={(event) => {
                      const enabled = event.currentTarget.checked;
                      event.currentTarget.checked = props.importSettings?.organize_media ?? false;
                      props.onOrganizeMedia?.(enabled);
                    }}
                  />
                  Keep MyTunes Media folder organized
                </label>
              </Show>
              <span class="watched-folders-label">Watched folders</span>
              <ul class="watched-folders" aria-label="Watched folders">
                <For each={props.importSettings?.watched_folders ?? []}>
                  {(path) => (
                    <li>
                      <span title={path}>{path}</span>
                      <button
                        type="button"
                        aria-label={`Remove watched folder ${path}`}
                        onClick={() => props.onRemoveWatch?.(path)}
                      >
                        Remove
                      </button>
                    </li>
                  )}
                </For>
              </ul>
              <button type="button" class="add-watch" onClick={props.onWatchFolder}>
                Add Watched Folder…
              </button>
              <Show when={props.preferenceError}>{(error) => <p role="alert">{error()}</p>}</Show>
            </fieldset>
          </Show>
          <Show when={props.onSyncEnabled}>
            <fieldset class="sync-options" disabled={props.preferenceBusy}>
              <legend>Devices</legend>
              <label class="allow-sync">
                <input
                  type="checkbox"
                  checked={props.syncStatus?.enabled ?? false}
                  disabled={!props.syncStatus}
                  onChange={(event) => {
                    const enabled = event.currentTarget.checked;
                    event.currentTarget.checked = props.syncStatus?.enabled ?? false;
                    props.onSyncEnabled?.(enabled);
                  }}
                />
                Allow Wi-Fi sync
              </label>
              <Show when={props.onSyncFixedPort}>
                {(save) => (
                  <SyncPortField status={props.syncStatus} onSave={(port) => save()(port)} />
                )}
              </Show>
              <p class="sync-state" aria-live="polite">
                {syncStateText(props.syncStatus)}
              </p>
              <PairedDevices devices={props.devices ?? []} onForget={props.onForgetDevice} />
            </fieldset>
          </Show>
        </div>
      </details>
    </footer>
  );
}

function SyncPortField(props: {
  status?: SyncStatus_Serialize;
  onSave: (port: number | null) => void;
}) {
  const [draft, setDraft] = createSignal<string>();
  const configured = () => props.status?.fixed_port ?? null;
  const value = () => draft() ?? configured()?.toString() ?? "";
  const port = () => (value() === "" ? null : Number(value()));
  const valid = () =>
    value() === "" ||
    (/^\d{1,5}$/.test(value()) && Number(value()) >= 1 && Number(value()) <= 65535);
  return (
    <>
      <div class="sync-port-setting">
        <label>
          Wi-Fi sync port
          <input
            type="text"
            inputmode="numeric"
            placeholder="Automatic"
            value={value()}
            disabled={!props.status}
            aria-invalid={valid() ? "false" : "true"}
            onInput={(event) => setDraft(event.currentTarget.value)}
          />
        </label>
        <button
          type="button"
          disabled={!props.status || !valid() || port() === configured()}
          onClick={() => {
            props.onSave(port());
            setDraft(undefined);
          }}
        >
          Apply port
        </button>
      </div>
      <p class="sync-state">
        Leave blank for automatic. Applying a new port interrupts active syncs.
      </p>
    </>
  );
}

/** Paired phones with a two-step Forget, so one stray click can't unpair a phone. */
function PairedDevices(props: {
  devices: readonly PairedDevice_Serialize[];
  onForget?: (id: string) => void;
}) {
  const [confirming, setConfirming] = createSignal<string>();
  return (
    <Show when={props.devices.length > 0}>
      <span class="paired-devices-label">Paired phones</span>
      <ul class="paired-devices" aria-label="Paired phones">
        <For each={props.devices}>
          {(device) => (
            <li>
              <span>{device.name}</span>
              <Show
                when={confirming() === device.id}
                fallback={
                  <button
                    type="button"
                    aria-label={`Forget ${device.name}`}
                    onClick={() => setConfirming(device.id)}
                  >
                    Forget
                  </button>
                }
              >
                <button
                  type="button"
                  aria-label={`Confirm forgetting ${device.name}`}
                  onClick={() => {
                    setConfirming(undefined);
                    props.onForget?.(device.id);
                  }}
                >
                  Confirm Forget
                </button>
                <button type="button" onClick={() => setConfirming(undefined)}>
                  Keep
                </button>
              </Show>
            </li>
          )}
        </For>
      </ul>
    </Show>
  );
}

function syncStateText(status: SyncStatus_Serialize | undefined): string {
  if (!status) return "";
  if (status.running && status.error) return status.error;
  if (status.running) return `Paired phones can sync over Wi-Fi (port ${status.port}).`;
  if (status.enabled && status.error) return `Wi-Fi sync could not start: ${status.error}`;
  return "Paired phones can't sync while this is off.";
}

/** Desktop layout shared by the fixture preview and the connected library. */
export function LibraryWindow(props: WindowProps) {
  // The aria label, fallback condition and body all read the same child. A
  // JSX-valued prop here created multiple off-DOM elements.
  const content = createMemo(() => props.content?.());
  const activeLabel = () =>
    props.sources
      .flatMap((group) => group.sources)
      .find((source) => (source.id ?? source.name) === props.activeSource)?.name ??
    props.activeSource;
  return (
    <div
      class="library-window"
      style={{
        "--window-sidebar": props.sidebarWidth ? `${props.sidebarWidth}px` : undefined,
        "--window-browser": props.browserHeight ? `${props.browserHeight}px` : undefined,
      }}
    >
      <Toolbar {...props} />
      <div class="library-body">
        <SourceList {...props} />
        <main class="library-content" aria-label={content() ? activeLabel() : "Music library"}>
          <Show
            keyed
            when={content()}
            fallback={
              <>
                <Show when={props.albumBack}>
                  {(back) => (
                    <div class="album-grid-back">
                      <button type="button" onClick={back()}>
                        ‹ All Albums
                      </button>
                    </div>
                  )}
                </Show>
                <Show when={props.showBrowser}>
                  <ColumnBrowser
                    facets={props.facets}
                    onSelect={props.onFacet}
                    onResize={props.onBrowserResize}
                  />
                </Show>
                <VirtualTable {...props} />
              </>
            }
          >
            {(rendered) => rendered}
          </Show>
        </main>
      </div>
      <StatusBar {...props} />
    </div>
  );
}
