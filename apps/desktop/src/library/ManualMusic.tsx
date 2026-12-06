import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { commands } from "../bindings";

type ReadResult = Awaited<ReturnType<typeof commands.syncDeviceManualTracks>>;
type Song = Extract<ReadResult, { status: "ok" }>["data"][number];

export function ManualMusic(props: {
  id: string;
  revision?: string;
  running: boolean;
  changed: () => void;
}) {
  const [rows, setRows] = createSignal<Song[]>();
  const [selected, setSelected] = createSignal<string[]>([]);
  const [busy, setBusy] = createSignal(false);
  const [notice, setNotice] = createSignal("");
  const [retry, setRetry] = createSignal(0);
  let generation = 0;
  onCleanup(() => {
    generation += 1;
  });

  createEffect(
    () => [props.id, props.revision, retry()] as const,
    ([id]) => {
      const request = ++generation;
      void commands
        .syncDeviceManualTracks(id)
        .then((result) => {
          if (request !== generation) return;
          if (result.status !== "ok") throw result.error;
          setRows(result.data);
          setSelected((current) =>
            current.filter((id) => result.data.some((row) => row.id === id)),
          );
          setNotice("");
        })
        .catch(() => {
          if (request === generation) setNotice("Could not load this phone’s music.");
        });
    },
  );

  async function removeSelected() {
    const ids = selected();
    if (!ids.length || busy() || props.running) return;
    setBusy(true);
    setNotice("");
    const request = ++generation;
    try {
      const result = await commands.syncDeviceManualEdit(props.id, { kind: "remove_tracks", ids });
      if (request !== generation) return;
      if (result.status !== "ok") throw result.error;
      setRows(result.data);
      setSelected([]);
      setNotice("Selected songs will be removed on the next sync.");
      props.changed();
    } catch {
      if (request === generation) setNotice("Could not remove the selected songs.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <section
      aria-label="Music on this phone"
      class="manual-music"
      onKeyDown={(event) => {
        if (event.key === "Delete" && selected().length) {
          event.preventDefault();
          void removeSelected();
        }
      }}
    >
      <h4>Music on this phone</h4>
      <p>
        Drag songs or a playlist onto this phone in the sidebar. Changes take effect at the next
        sync.
      </p>
      <Show
        when={rows()}
        fallback={
          <Show when={notice()} fallback={<p>Loading songs…</p>}>
            <button type="button" onClick={() => setRetry((n) => n + 1)}>
              Retry loading songs
            </button>
          </Show>
        }
      >
        {(songs) => (
          <Show when={songs().length} fallback={<p>No songs selected for this phone yet.</p>}>
            <div class="manual-tracks">
              <table>
                <thead>
                  <tr>
                    <th scope="col">Select</th>
                    <th scope="col">Name</th>
                    <th scope="col">Artist</th>
                    <th scope="col">Album</th>
                    <th scope="col">Status</th>
                  </tr>
                </thead>
                <tbody>
                  <For each={songs()}>
                    {(song) => (
                      <tr>
                        <td>
                          <input
                            type="checkbox"
                            aria-label={`Select ${song.title ?? "Untitled"}`}
                            checked={selected().includes(song.id)}
                            onChange={(event) => {
                              if (event.currentTarget.checked)
                                setSelected((ids) => [...ids, song.id]);
                              else setSelected((ids) => ids.filter((id) => id !== song.id));
                            }}
                          />
                        </td>
                        <td>{song.title ?? "Untitled"}</td>
                        <td>{song.artist ?? "—"}</td>
                        <td>{song.album ?? "—"}</td>
                        <td>
                          {song.installed ? "On phone" : song.missing ? "Missing file" : "Queued"}
                        </td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </div>
            <button
              type="button"
              disabled={!selected().length || busy() || props.running}
              onClick={() => void removeSelected()}
            >
              Remove Selected
            </button>
          </Show>
        )}
      </Show>
      <Show when={notice()}>
        <p role="status">{notice()}</p>
      </Show>
    </section>
  );
}
