import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { commands } from "../bindings";
import { Icon } from "./Icon";
import { artUrl } from "./ipc";

type Result = Awaited<ReturnType<typeof commands.albumList>>;
export type Album = Extract<Result, { status: "ok" }>["data"][number];
const rowHeight = 178;

/** Cover grid with a fixed row pitch and only the visible rows mounted. */
export function AlbumGrid(props: {
  albums: readonly Album[];
  selected?: string;
  onSelect: (album: Album) => void;
  onOpen: (album: Album) => void;
}) {
  const [top, setTop] = createSignal(0);
  const [height, setHeight] = createSignal(600);
  const [columns, setColumns] = createSignal(4);
  let viewport: HTMLElement | undefined;
  let observer: ResizeObserver | undefined;
  onCleanup(() => observer?.disconnect());
  const total = () => Math.ceil(props.albums.length / columns());
  const start = () => Math.min(total(), Math.max(0, Math.floor(top() / rowHeight) - 2));
  const end = () => Math.min(total(), start() + Math.ceil(height() / rowHeight) + 5);
  const visible = createMemo(() => props.albums.slice(start() * columns(), end() * columns()));
  function mount(element: HTMLElement) {
    viewport = element;
    const size = () => {
      setColumns(Math.max(1, Math.floor((element.clientWidth - 16) / 150)));
      setHeight(element.clientHeight || 600);
    };
    size();
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(size);
      observer.observe(element);
    }
  }
  function key(event: KeyboardEvent, index: number) {
    const next = {
      ArrowLeft: index - 1,
      ArrowRight: index + 1,
      ArrowUp: index - columns(),
      ArrowDown: index + columns(),
      Home: 0,
      End: props.albums.length - 1,
    }[event.key];
    if (next === undefined || !viewport) return;
    const clamped = Math.max(0, Math.min(next, props.albums.length - 1));
    const album = props.albums[clamped];
    if (!album) return;
    event.preventDefault();
    props.onSelect(album);
    const y = Math.floor(clamped / columns()) * rowHeight;
    if (y < viewport.scrollTop) viewport.scrollTop = y;
    else if (y + rowHeight > viewport.scrollTop + height())
      viewport.scrollTop = y + rowHeight - height();
    setTop(viewport.scrollTop);
    requestAnimationFrame(() =>
      viewport
        ?.querySelector<HTMLButtonElement>(`[data-album-index="${clamped}"]`)
        ?.focus({ preventScroll: true }),
    );
  }
  return (
    <section
      class="album-grid"
      aria-label="Albums"
      ref={mount}
      onScroll={(event) => setTop(event.currentTarget.scrollTop)}
    >
      <Show when={props.albums.length} fallback={<p>No albums in this view.</p>}>
        <div aria-hidden="true" style={{ height: `${start() * rowHeight}px` }} />
        <div
          class="album-grid-tiles"
          style={{ "grid-template-columns": `repeat(${columns()}, minmax(0, 1fr))` }}
        >
          <For each={visible()}>
            {(album, index) => {
              const position = () => start() * columns() + index();
              return (
                <button
                  class="album-card"
                  type="button"
                  data-album-index={position()}
                  aria-pressed={album.key === props.selected ? "true" : "false"}
                  onClick={() => props.onSelect(album)}
                  onDblClick={() => props.onOpen(album)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      props.onOpen(album);
                    } else key(event, position());
                  }}
                >
                  <span class="album-cover">
                    <Show when={album.artwork_id} fallback={<Icon name="music" />}>
                      {(id) => (
                        <img src={artUrl(id(), 300)} loading="lazy" alt="" draggable="false" />
                      )}
                    </Show>
                  </span>
                  <strong title={album.title}>{album.title}</strong>
                  <span>
                    {[album.artist, album.year].filter(Boolean).join(" · ") || "Unknown Artist"}
                  </span>
                </button>
              );
            }}
          </For>
        </div>
        <div
          aria-hidden="true"
          style={{ height: `${Math.max(0, total() - end()) * rowHeight}px` }}
        />
      </Show>
    </section>
  );
}
