import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import {
  commands,
  type MusicChoice,
  type MusicChoices,
  type MusicEstimate,
  type MusicSettings_Serialize,
} from "../bindings";
import { ManualMusic } from "./ManualMusic";

const GB = 1_000_000_000;
const limits = [0, GB, 2 * GB, 5 * GB, 10 * GB, 20 * GB];
const groups = [
  ["playlists", "Playlists"],
  ["artists", "Artists"],
  ["albums", "Albums"],
  ["genres", "Genres"],
] as const;
type Group = (typeof groups)[number][0];

// A storage refresh can remount the selected device pane. Let saves in flight
// finish before a remounted pane reads that device’s preferences.
const writes = new Map<string, Promise<void>>();

function formatSpace(bytes: number) {
  if (bytes >= GB) return `${(Math.ceil(bytes / (GB / 10)) / 10).toFixed(1)} GB`;
  if (bytes >= 1_000_000) return `${Math.ceil(bytes / 1_000_000)} MB`;
  if (bytes >= 1000) return `${Math.ceil(bytes / 1000)} KB`;
  return `${bytes} B`;
}

export function DeviceMusicControls(props: {
  id: string;
  name: string;
  capacity: number | null;
  online: boolean;
  running: boolean;
  manualRevision?: string;
}) {
  const [settings, setSettings] = createSignal<MusicSettings_Serialize>();
  const [choices, setChoices] = createSignal<MusicChoices>();
  const [estimate, setEstimate] = createSignal<MusicEstimate | null>(null);
  const [loadingError, setLoadingError] = createSignal(false);
  const [feedback, setFeedback] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [requesting, setRequesting] = createSignal(false);
  const [reload, setReload] = createSignal(0);
  const [switchTo, setSwitchTo] = createSignal<"all" | "selected">();
  let edit = 0;
  let disposed = false;
  let lastSaved: MusicSettings_Serialize | undefined;
  onCleanup(() => {
    disposed = true;
  });

  createEffect(
    () => [props.id, props.manualRevision, reload()] as const,
    ([id]) => {
      let current = true;
      setLoadingError(false);
      void (async () => {
        try {
          await writes.get(id);
          const result = await commands.syncDeviceMusicGet(id);
          if (!current) return;
          if (result.status !== "ok") throw result.error;
          lastSaved = result.data.settings;
          setSettings(result.data.settings);
          setChoices(result.data.choices);
          setEstimate(result.data.estimate);
        } catch {
          if (current) setLoadingError(true);
        }
      })();
      return () => {
        current = false;
      };
    },
  );

  function save(patch: Partial<MusicSettings_Serialize>) {
    const current = settings();
    if (!current) return;
    const next = { ...current, ...patch };
    const id = props.id;
    const request = ++edit;
    setFeedback("");
    setSettings(next);
    setSaving(true);
    const write = (writes.get(id) ?? Promise.resolve()).then(async () => {
      try {
        const result = await commands.syncDeviceMusicSave(id, next);
        if (result.status !== "ok") throw result.error;
        lastSaved = next;
        if (!disposed && request === edit) setEstimate(result.data);
      } catch {
        if (!disposed && request === edit) {
          setSettings(lastSaved);
          setFeedback("Could not save music settings.");
        }
      } finally {
        if (!disposed && request === edit) setSaving(false);
      }
    });
    writes.set(id, write);
    void write.then(() => {
      if (writes.get(id) === write) writes.delete(id);
    });
  }

  function toggle(group: Group, id: string, checked: boolean) {
    const selected = settings()?.[group] ?? [];
    save({
      [group]: checked ? [...new Set([...selected, id])] : selected.filter((entry) => entry !== id),
    });
  }

  const extra = () => estimate()?.extra_bytes ?? 0;
  const canStart = () =>
    !!settings() && props.online && !props.running && !saving() && !requesting() && extra() === 0;
  async function start() {
    if (!canStart()) return;
    setRequesting(true);
    try {
      const result = await commands.syncDeviceStart(props.id);
      if (result.status !== "ok") throw result.error;
      setFeedback(
        {
          queued: `Sync requested. Waiting for ${props.name}…`,
          offline: `Open MyTunes Pod on ${props.name} and connect to the same network.`,
          busy: "This phone is already syncing.",
          over_capacity: "The selection no longer fits. Review its storage and try again.",
        }[result.data],
      );
      if (result.data === "over_capacity") setReload((n) => n + 1);
    } catch {
      setFeedback("Could not request sync.");
    } finally {
      setRequesting(false);
    }
  }

  return (
    <section class="sync-music" aria-label="Music settings">
      <h3>Music</h3>
      <Show
        when={settings()}
        fallback={
          <Show when={loadingError()} fallback={<p>Loading music settings…</p>}>
            <p>Could not load music settings.</p>
            <button type="button" onClick={() => setReload((n) => n + 1)}>
              Retry
            </button>
          </Show>
        }
      >
        {(current) => (
          <>
            <fieldset>
              <legend>Sync music</legend>
              <label>
                <input
                  type="radio"
                  name="music-sync-mode"
                  checked={current().mode === "all"}
                  disabled={saving() || props.running}
                  onClick={(event) => {
                    if (current().mode === "manual") {
                      event.preventDefault();
                      setSwitchTo("all");
                    }
                  }}
                  onChange={() => save({ mode: "all" })}
                />
                Entire music library
              </label>
              <label>
                <input
                  type="radio"
                  name="music-sync-mode"
                  checked={current().mode === "selected"}
                  disabled={saving() || props.running}
                  onClick={(event) => {
                    if (current().mode === "manual") {
                      event.preventDefault();
                      setSwitchTo("selected");
                    }
                  }}
                  onChange={() => save({ mode: "selected" })}
                />
                Selected playlists, artists, albums and genres
              </label>
              <label>
                <input
                  type="radio"
                  name="music-sync-mode"
                  checked={current().mode === "manual"}
                  disabled={saving() || props.running}
                  onChange={() => save({ mode: "manual" })}
                />
                Manually manage music
              </label>
            </fieldset>
            <Show when={switchTo()}>
              {(mode) => (
                <div class="manual-warning" role="alert">
                  <p>
                    Switching to automatic sync replaces this phone’s manual selection. Songs
                    excluded by the new selection will be removed at the next sync.
                  </p>
                  <button type="button" onClick={() => setSwitchTo(undefined)}>
                    Keep Manual
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      const next = mode();
                      setSwitchTo(undefined);
                      save({ mode: next });
                    }}
                  >
                    Switch to Automatic
                  </button>
                </div>
              )}
            </Show>
            <Show when={current().mode === "manual" && !saving()}>
              <ManualMusic
                id={props.id}
                revision={props.manualRevision}
                running={props.running}
                changed={() => setReload((n) => n + 1)}
              />
            </Show>
            <Show when={current().mode === "selected" && choices()}>
              {(options) => (
                <For each={groups}>
                  {([key, label]) => (
                    <CollectionChoices
                      title={label}
                      choices={options()[key]}
                      selected={current()[key]}
                      onToggle={(id, checked) => toggle(key, id, checked)}
                    />
                  )}
                </For>
              )}
            </Show>
            <Show when={current().mode !== "manual"}>
              <label class="sync-music-row">
                <input
                  type="checkbox"
                  checked={current().only_checked}
                  onChange={(event) => save({ only_checked: event.currentTarget.checked })}
                />
                Only sync checked songs
              </label>
            </Show>
            <label class="sync-music-row">
              Reserve free space
              <select
                value={current().reserve_bytes?.toString() ?? ""}
                onChange={(event) =>
                  save({
                    reserve_bytes:
                      event.currentTarget.value === "" ? null : Number(event.currentTarget.value),
                  })
                }
              >
                <option value="">Automatic (usually 1 GB)</option>
                <For each={limits}>{(bytes) => <option value={bytes}>{bytes / GB} GB</option>}</For>
                <Show
                  when={
                    current().reserve_bytes != null &&
                    !limits.includes(current().reserve_bytes ?? 0)
                  }
                >
                  <option value={current().reserve_bytes ?? 0}>
                    {formatSpace(current().reserve_bytes ?? 0)}
                  </option>
                </Show>
              </select>
            </label>
            <Show when={current().mode !== "manual"}>
              <label class="sync-music-row">
                <input
                  type="checkbox"
                  checked={current().auto_sync}
                  onChange={(event) => save({ auto_sync: event.currentTarget.checked })}
                />
                Automatically sync when this phone connects
              </label>
            </Show>
            <Show
              when={estimate()}
              fallback={<p>Projected storage appears after the phone reports its capacity.</p>}
            >
              {(projected) => <ProjectedStorage estimate={projected()} capacity={props.capacity} />}
            </Show>
            <Show when={extra() > 0}>
              <p class="sync-over-capacity" role="alert">
                Not enough space on {props.name}: remove {formatSpace(extra())}.
              </p>
            </Show>
            <button
              class="sync-start"
              type="button"
              disabled={!canStart()}
              onClick={() => void start()}
            >
              Sync
            </button>
            <p class="sync-music-feedback" aria-live="polite">
              {saving()
                ? "Updating storage…"
                : feedback() || (!props.online ? `Open MyTunes Pod on ${props.name} to sync.` : "")}
            </p>
          </>
        )}
      </Show>
    </section>
  );
}

function CollectionChoices(props: {
  title: string;
  choices: MusicChoice[];
  selected: string[];
  onToggle: (id: string, checked: boolean) => void;
}) {
  const [expanded, setExpanded] = createSignal(false);
  const [search, setSearch] = createSignal("");
  const matches = () => {
    const query = search().trim().toLocaleLowerCase();
    return props.choices.filter(({ label }) => label.toLocaleLowerCase().includes(query));
  };
  return (
    <details class="sync-collection" onToggle={(event) => setExpanded(event.currentTarget.open)}>
      <summary>
        {props.title} ({props.selected.length} selected)
      </summary>
      <Show when={expanded()}>
        <input
          type="search"
          aria-label={`Filter ${props.title.toLocaleLowerCase()}`}
          placeholder={`Filter ${props.title.toLocaleLowerCase()}`}
          value={search()}
          onInput={(event) => setSearch(event.currentTarget.value)}
        />
        <div class="sync-collection-items">
          <For each={matches().slice(0, 80)} fallback={<p>No matches.</p>}>
            {(item) => (
              <label>
                <input
                  type="checkbox"
                  checked={props.selected.includes(item.id)}
                  onChange={(event) => props.onToggle(item.id, event.currentTarget.checked)}
                />
                {item.label}
              </label>
            )}
          </For>
        </div>
        <Show when={matches().length > 80}>
          <p>Showing 80 matches. Use the filter to find more.</p>
        </Show>
      </Show>
    </details>
  );
}

function ProjectedStorage(props: { estimate: MusicEstimate; capacity: number | null }) {
  const capacity = () =>
    props.capacity ||
    props.estimate.audio_bytes + props.estimate.other_bytes + props.estimate.free_bytes ||
    1;
  const percent = (bytes: number) => `${Math.min(100, (bytes / capacity()) * 100)}%`;
  return (
    <figure
      class="sync-capacity"
      data-over-capacity={props.estimate.extra_bytes > 0 ? "true" : undefined}
    >
      <figcaption>
        Projected storage · {props.estimate.tracks} {props.estimate.tracks === 1 ? "song" : "songs"}
      </figcaption>
      <div class="sync-capacity-bar" aria-hidden="true">
        <span class="audio" style={{ "inline-size": percent(props.estimate.audio_bytes) }} />
        <span class="other" style={{ "inline-size": percent(props.estimate.other_bytes) }} />
      </div>
      {/* biome-ignore lint/a11y/noRedundantRoles: Keep list semantics in WebKit with list-style: none. */}
      <ul role="list" aria-label="Projected storage">
        <li>Audio {formatSpace(props.estimate.audio_bytes)}</li>
        <li>Other {formatSpace(props.estimate.other_bytes)}</li>
        <li>Free {formatSpace(props.estimate.free_bytes)}</li>
      </ul>
    </figure>
  );
}
