import { createEffect, createSignal, For, Show } from "solid-js";
import type { commands } from "../bindings";
import { artUrl } from "./ipc";

type ReadResult = Awaited<ReturnType<typeof commands.tracksInfo>>;
export type InfoRow = Extract<ReadResult, { status: "ok" }>["data"][number];
export type InfoPatch = Parameters<typeof commands.tracksSaveInfo>[1];
type TagPatch = NonNullable<InfoPatch["tags"]>;
type Tab = "Summary" | "Info" | "Artwork" | "Options";
type Draft = Record<string, string>;
const tabs: readonly Tab[] = ["Summary", "Info", "Artwork", "Options"];
const tagFields = [
  ["title", "Name", "text"],
  ["artist", "Artist", "text"],
  ["album", "Album", "text"],
  ["album_artist", "Album artist", "text"],
  ["composer", "Composer", "text"],
  ["genre", "Genre", "text"],
  ["year", "Year", "number"],
  ["track_number", "Track number", "number"],
  ["track_total", "Tracks on disc", "number"],
  ["disc_number", "Disc number", "number"],
  ["disc_total", "Discs in album", "number"],
  ["sort_title", "Sort name", "text"],
  ["sort_artist", "Sort artist", "text"],
  ["sort_album", "Sort album", "text"],
  ["sort_album_artist", "Sort album artist", "text"],
] as const;

function common<T>(rows: readonly InfoRow[], get: (row: InfoRow) => T) {
  const first = rows[0];
  const value = first ? get(first) : undefined;
  return { value, mixed: rows.some((row) => get(row) !== value) };
}

interface Props {
  rows?: readonly InfoRow[];
  busy: boolean;
  error: string;
  close: () => void;
  chooseCover: () => Promise<string | undefined>;
  save: (patch: InfoPatch) => void;
}

export function GetInfo(props: Props) {
  const [tab, setTab] = createSignal<Tab>("Summary");
  const [draft, setDraft] = createSignal<Draft>({});
  const [cover, setCover] = createSignal<InfoPatch["cover"]>();
  const rows = () => props.rows ?? [];
  const edited = () => Object.keys(draft()).length > 0 || cover() !== undefined;
  let dialog: HTMLDialogElement | undefined;
  let generation = 0;

  createEffect(
    () => props.rows,
    (selection) => {
      generation += 1;
      setTab("Summary");
      setDraft({});
      setCover(undefined);
      if (selection && dialog && !dialog.open) {
        if (typeof dialog.showModal === "function") dialog.showModal();
        else dialog.setAttribute("open", "");
      } else if (!selection && dialog?.open) {
        if (typeof dialog.close === "function") dialog.close();
        else dialog.removeAttribute("open");
      }
    },
  );

  function input(field: string, value: string) {
    setDraft((draft) => ({ ...draft, [field]: value }));
  }

  async function choose() {
    const initial = generation;
    const path = await props.chooseCover();
    if (path && initial === generation) setCover({ kind: "replace", path });
  }

  function save() {
    const data = draft();
    const tags: TagPatch = {};
    for (const [field, , type] of tagFields) {
      const value = data[field];
      if (value === undefined) continue;
      const original = common(rows(), (row) => row.tags[field]);
      const desired = !value.trim() ? null : type === "number" ? Number(value) : value;
      if (!original.mixed && (original.value ?? null) === desired) continue;
      const edit = !value.trim()
        ? { kind: "clear" }
        : { kind: "set", value: type === "number" ? Number(value) : value };
      Object.assign(tags, { [field]: edit });
    }
    const compilationChanged = common(rows(), (row) => row.tags.compilation);
    const ratingChanged = common(rows(), (row) => row.rating);
    if (
      data.compilation !== undefined &&
      (compilationChanged.mixed || compilationChanged.value !== (data.compilation === "true"))
    )
      tags.compilation = { kind: "set", value: data.compilation === "true" };
    if (
      data.rating !== undefined &&
      (ratingChanged.mixed || ratingChanged.value !== Number(data.rating) * 20)
    )
      tags.rating = { kind: "set", value: Number(data.rating) * 20 };
    const changedFlag = (field: "remember_position" | "skip_when_shuffling") => {
      if (data[field] === undefined) return undefined;
      const before = common(rows(), (row) => row[field]);
      const wanted = data[field] === "true";
      return before.mixed || before.value !== wanted ? wanted : undefined;
    };
    props.save({
      tags,
      options: {
        remember_position: changedFlag("remember_position"),
        skip_when_shuffling: changedFlag("skip_when_shuffling"),
      },
      cover: cover(),
    });
  }

  function description<T>(get: (row: InfoRow) => T | null, format: (v: T) => string = String) {
    const item = common(rows(), get);
    return item.mixed ? "Mixed" : item.value == null ? "—" : format(item.value);
  }

  const currentArt = () => common(rows(), (row) => row.artwork_id);
  const coverLabel = () => {
    const change = cover();
    if (change?.kind === "replace") return change.path.split(/[\\/]/).at(-1) ?? change.path;
    if (change?.kind === "remove") return "Artwork will be removed";
    return currentArt().mixed ? "Mixed artwork" : "No artwork";
  };

  return (
    <dialog
      class="remove-tracks get-info"
      aria-labelledby="get-info-title"
      ref={(element) => {
        dialog = element;
      }}
      onCancel={(event) => {
        event.preventDefault();
        if (!props.busy) props.close();
      }}
    >
      <h2 id="get-info-title">
        {rows().length > 1 ? `Get Info · ${rows().length} songs` : "Get Info"}
      </h2>
      <div class="info-tabs" role="tablist" aria-label="Get Info panels">
        <For each={tabs}>
          {(name) => (
            <button
              id={`info-tab-${name}`}
              type="button"
              role="tab"
              aria-selected={tab() === name ? "true" : "false"}
              aria-controls={`info-panel-${name}`}
              onClick={() => setTab(name)}
            >
              {name}
            </button>
          )}
        </For>
      </div>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (edited() && !props.busy) save();
        }}
      >
        <section
          id="info-panel-Summary"
          role="tabpanel"
          aria-labelledby="info-tab-Summary"
          hidden={tab() !== "Summary"}
        >
          <dl class="info-data">
            <dt>Name</dt>
            <dd>{description((row) => row.tags.title)}</dd>
            <dt>Kind</dt>
            <dd>{description((row) => row.codec)}</dd>
            <dt>Size</dt>
            <dd>
              {description(
                (row) => row.size_bytes,
                (size) => `${size.toLocaleString()} bytes`,
              )}
            </dd>
            <dt>Bit rate</dt>
            <dd>
              {description(
                (row) => row.bitrate_kbps,
                (rate) => `${rate} kbps`,
              )}
            </dd>
            <dt>Sample rate</dt>
            <dd>
              {description(
                (row) => row.sample_rate_hz,
                (rate) => `${rate.toLocaleString()} Hz`,
              )}
            </dd>
            <dt>Date added</dt>
            <dd>
              {description(
                (row) => row.date_added_ms,
                (date) => new Date(date).toLocaleDateString(),
              )}
            </dd>
            <dt>Plays</dt>
            <dd>
              {description(
                (row) => row.play_count,
                (count) => count.toLocaleString(),
              )}
            </dd>
            <dt>File</dt>
            <dd>{description((row) => row.path)}</dd>
          </dl>
        </section>
        <section
          id="info-panel-Info"
          role="tabpanel"
          aria-labelledby="info-tab-Info"
          hidden={tab() !== "Info"}
        >
          <div class="info-fields">
            <For each={tagFields}>
              {([field, label, type]) => {
                const value = () => common(rows(), (row) => row.tags[field]);
                return (
                  <label>
                    {label}
                    <input
                      type={type}
                      name={field}
                      value={draft()[field] ?? (value().mixed ? "" : String(value().value ?? ""))}
                      placeholder={value().mixed ? "Mixed" : undefined}
                      min={type === "number" ? 1 : undefined}
                      max={type === "number" ? 65535 : undefined}
                      onInput={(event) => input(field, event.currentTarget.value)}
                    />
                  </label>
                );
              }}
            </For>
            <Choice
              label="Compilation"
              field="compilation"
              draft={draft()}
              rows={rows()}
              get={(row) => row.tags.compilation}
              change={input}
            />
          </div>
        </section>
        <section
          id="info-panel-Artwork"
          role="tabpanel"
          aria-labelledby="info-tab-Artwork"
          hidden={tab() !== "Artwork"}
        >
          <div class="info-artwork">
            <Show
              when={!cover() && !currentArt().mixed && currentArt().value}
              fallback={<p>{coverLabel()}</p>}
            >
              {(id) => <img src={artUrl(id(), 300)} alt="Current front cover" />}
            </Show>
            <div class="info-actions">
              <button type="button" disabled={props.busy} onClick={() => void choose()}>
                {currentArt().value || currentArt().mixed ? "Replace Artwork…" : "Add Artwork…"}
              </button>
              <button
                type="button"
                disabled={props.busy || (!currentArt().mixed && !currentArt().value && !cover())}
                onClick={() => setCover({ kind: "remove" })}
              >
                Remove Artwork
              </button>
              <Show when={cover()}>
                <button type="button" disabled={props.busy} onClick={() => setCover(undefined)}>
                  Undo Artwork Change
                </button>
              </Show>
            </div>
          </div>
        </section>
        <section
          id="info-panel-Options"
          role="tabpanel"
          aria-labelledby="info-tab-Options"
          hidden={tab() !== "Options"}
        >
          <div class="info-fields">
            <label>
              Rating
              <select
                value={
                  draft().rating ??
                  description(
                    (row) => row.rating,
                    (rating) => String(rating / 20),
                  )
                }
                onChange={(event) => input("rating", event.currentTarget.value)}
              >
                <Show when={common(rows(), (row) => row.rating).mixed}>
                  <option value="Mixed" disabled>
                    Mixed
                  </option>
                </Show>
                <For each={[0, 1, 2, 3, 4, 5]}>
                  {(rating) => (
                    <option value={String(rating)}>
                      {rating === 0 ? "Unrated" : `${rating} ${rating === 1 ? "star" : "stars"}`}
                    </option>
                  )}
                </For>
              </select>
            </label>
            <Choice
              label="Remember position"
              field="remember_position"
              draft={draft()}
              rows={rows()}
              get={(row) => row.remember_position}
              change={input}
            />
            <Choice
              label="Skip when shuffling"
              field="skip_when_shuffling"
              draft={draft()}
              rows={rows()}
              get={(row) => row.skip_when_shuffling}
              change={input}
            />
          </div>
          <dl class="info-data">
            <dt>Sound Check (track)</dt>
            <dd>
              {description(
                (row) => row.track_gain_db,
                (gain) => `${gain.toFixed(1)} dB`,
              )}
            </dd>
            <dt>Sound Check (album)</dt>
            <dd>
              {description(
                (row) => row.album_gain_db,
                (gain) => `${gain.toFixed(1)} dB`,
              )}
            </dd>
          </dl>
        </section>
        <Show when={props.error}>
          <p role="alert">{props.error}</p>
        </Show>
        <div class="info-actions">
          <button type="button" disabled={props.busy} onClick={props.close}>
            Cancel
          </button>
          <button type="submit" disabled={props.busy || !edited()}>
            {props.busy ? "Saving…" : "Save"}
          </button>
        </div>
      </form>
    </dialog>
  );
}

function Choice(props: {
  label: string;
  field: string;
  draft: Draft;
  rows: readonly InfoRow[];
  get: (row: InfoRow) => boolean;
  change: (field: string, value: string) => void;
}) {
  const value = () => common(props.rows, props.get);
  return (
    <label>
      {props.label}
      <select
        value={
          props.draft[props.field] ?? (value().mixed ? "mixed" : String(value().value ?? false))
        }
        onChange={(event) => props.change(props.field, event.currentTarget.value)}
      >
        <Show when={value().mixed}>
          <option value="mixed" disabled>
            Mixed
          </option>
        </Show>
        <option value="true">Yes</option>
        <option value="false">No</option>
      </select>
    </label>
  );
}
