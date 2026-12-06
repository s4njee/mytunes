import { createEffect, Show } from "solid-js";

export function MissingTrack(props: {
  stage?: "locate" | "search";
  busy: boolean;
  error: string;
  close: () => void;
  proceed: () => void;
}) {
  let dialog: HTMLDialogElement | undefined;
  createEffect(
    () => !!props.stage,
    (open) => {
      if (!dialog) return;
      if (open && !dialog.open) {
        if (typeof dialog.showModal === "function") dialog.showModal();
        else dialog.setAttribute("open", "");
      } else if (!open && dialog.open) {
        if (typeof dialog.close === "function") dialog.close();
        else dialog.removeAttribute("open");
      }
    },
  );
  return (
    <dialog
      class="remove-tracks"
      aria-labelledby="missing-heading"
      ref={(element) => {
        dialog = element;
      }}
      onCancel={(event) => {
        event.preventDefault();
        if (!props.busy) props.close();
      }}
    >
      <h2 id="missing-heading">
        {props.stage === "search" ? "Search for Other Songs?" : "Original File Not Found"}
      </h2>
      <p>
        {props.stage === "search"
          ? "Search the same folder for other missing songs?"
          : "The song could not be used because the original file could not be found. Locate?"}
      </p>
      <Show when={props.error}>
        <p role="alert">{props.error}</p>
      </Show>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!props.busy) props.proceed();
        }}
      >
        <button type="button" disabled={props.busy} onClick={props.close}>
          {props.stage === "search" ? "Done" : "Cancel"}
        </button>
        <button type="submit" disabled={props.busy}>
          {props.busy ? "Working…" : props.stage === "search" ? "Search Folder" : "Locate…"}
        </button>
      </form>
    </dialog>
  );
}
