import { createEffect, createSignal, For, Show } from "solid-js";
import { newSmartDefinition, type SmartDefinition, SmartRules } from "./SmartRules";

export interface ExistingPlaylist {
  id: string;
  name: string;
  folder: boolean;
  rules?: SmartDefinition;
}

export type PlaylistDraft =
  | { kind: "create"; name: string; folder: boolean; parentId: string | null }
  | {
      kind: "save_smart";
      id: string | null;
      name: string;
      parent_id: string | null;
      rules: SmartDefinition;
    }
  | { kind: "rename"; id: string; name: string }
  | { kind: "delete"; id: string };

interface PlaylistDialogProps {
  editor: "create" | ExistingPlaylist | undefined;
  folders: readonly { id: string; name: string }[];
  activeFolder?: string;
  error?: string;
  busy?: boolean;
  onSave: (draft: PlaylistDraft) => void;
  onClose: () => void;
}

export function PlaylistDialog(props: PlaylistDialogProps) {
  let dialog: HTMLDialogElement | undefined;
  const [name, setName] = createSignal("");
  const [type, setType] = createSignal("playlist");
  const [rules, setRules] = createSignal(newSmartDefinition());
  const [parent, setParent] = createSignal("");
  const [deleting, setDeleting] = createSignal(false);
  const existing = () => (typeof props.editor === "object" ? props.editor : undefined);

  createEffect(
    () => [props.editor, props.activeFolder] as const,
    ([editor, activeFolder], previous) => {
      if (previous?.[0] === editor) return;
      if (editor) {
        setName(editor === "create" ? "" : editor.name);
        setType(
          editor === "create"
            ? "playlist"
            : editor.rules
              ? "smart"
              : editor.folder
                ? "folder"
                : "playlist",
        );
        setRules(
          editor === "create" ? newSmartDefinition() : (editor.rules ?? newSmartDefinition()),
        );
        setParent(activeFolder ?? "");
        setDeleting(false);
        if (dialog && !dialog.open) {
          if (typeof dialog.showModal === "function") dialog.showModal();
          else dialog.setAttribute("open", "");
        }
      } else if (dialog?.open) {
        if (typeof dialog.close === "function") dialog.close();
        else dialog.removeAttribute("open");
      }
    },
  );

  function save() {
    const current = existing();
    if (current && deleting()) props.onSave({ kind: "delete", id: current.id });
    else if (type() === "smart")
      props.onSave({
        kind: "save_smart",
        id: current?.id ?? null,
        name: name(),
        parent_id: parent() || null,
        rules: rules(),
      });
    else if (current) props.onSave({ kind: "rename", id: current.id, name: name() });
    else
      props.onSave({
        kind: "create",
        name: name(),
        folder: type() === "folder",
        parentId: parent() || null,
      });
  }

  return (
    <dialog
      class={{
        "remove-tracks": true,
        "playlist-editor": true,
        "smart-playlist-editor": type() === "smart" && !deleting(),
      }}
      aria-labelledby="playlist-editor-heading"
      ref={(element) => {
        dialog = element;
      }}
      onCancel={(event) => {
        event.preventDefault();
        if (!props.busy) props.onClose();
      }}
    >
      <h2 id="playlist-editor-heading">
        {deleting() ? "Remove Playlist Source?" : existing() ? "Manage Playlist" : "New Playlist"}
      </h2>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!props.busy && (deleting() || name().trim())) save();
        }}
      >
        <Show
          when={!deleting()}
          fallback={
            <p>
              {existing()?.folder
                ? "The folder's playlists move up one level. No songs are deleted."
                : "The playlist is removed. Its songs stay in your library."}
            </p>
          }
        >
          <label>
            Name
            <input
              value={name()}
              onInput={(event) => setName(event.currentTarget.value)}
              required
            />
          </label>
          <Show when={!existing()}>
            <label>
              Type
              <select value={type()} onChange={(event) => setType(event.currentTarget.value)}>
                <option value="playlist">Playlist</option>
                <option value="folder">Folder</option>
                <option value="smart">Smart Playlist</option>
              </select>
            </label>
            <label>
              Inside
              <select value={parent()} onChange={(event) => setParent(event.currentTarget.value)}>
                <option value="">Playlists</option>
                <For each={props.folders}>
                  {(entry) => <option value={entry.id}>{entry.name}</option>}
                </For>
              </select>
            </label>
          </Show>
          <Show when={type() === "smart"}>
            <SmartRules definition={rules()} change={setRules} />
          </Show>
        </Show>
        <Show when={props.error}>
          <p role="alert">{props.error}</p>
        </Show>
        <div class="playlist-actions">
          <Show when={existing() && !deleting()}>
            <button type="button" disabled={props.busy} onClick={() => setDeleting(true)}>
              Delete…
            </button>
          </Show>
          <button type="button" disabled={props.busy} onClick={() => props.onClose()}>
            Cancel
          </button>
          <button type="submit" disabled={props.busy || (!deleting() && !name().trim())}>
            {deleting() ? "Remove" : existing() ? "Save" : "Create"}
          </button>
        </div>
      </form>
    </dialog>
  );
}
