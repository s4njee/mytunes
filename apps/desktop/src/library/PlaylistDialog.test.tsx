import { fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { expect, test } from "vitest";
import { PlaylistDialog, type PlaylistDraft } from "./PlaylistDialog";

test("the smart playlist dialog builds nested rules and saves the requested limit", async () => {
  const drafts: PlaylistDraft[] = [];
  render(() => (
    <PlaylistDialog
      editor="create"
      folders={[]}
      onClose={() => undefined}
      onSave={(draft) => drafts.push(draft)}
    />
  ));
  const dialog = await screen.findByRole("dialog", { name: "New Playlist" });
  const editor = within(dialog);
  fireEvent.input(editor.getByLabelText("Name"), { target: { value: "Weekend" } });
  fireEvent.change(editor.getByLabelText("Type"), { target: { value: "smart" } });
  const nameRule = await editor.findByRole("textbox", { name: "Rule value" });
  fireEvent.input(nameRule, { target: { value: "Blue" } });
  flush();
  fireEvent.click(editor.getByRole("button", { name: "Add group" }));
  const subgroup = within(await editor.findByRole("group", { name: "Rule group" }));
  fireEvent.change(subgroup.getByRole("combobox", { name: "Match" }), { target: { value: "any" } });
  flush();
  fireEvent.change(subgroup.getByRole("combobox", { name: "Rule column" }), {
    target: { value: "rating" },
  });
  await subgroup.findByRole("spinbutton", { name: "Rule value" });
  fireEvent.change(subgroup.getByRole("combobox", { name: "Comparison" }), {
    target: { value: "greater_than" },
  });
  flush();
  fireEvent.input(subgroup.getByRole("spinbutton", { name: "Rule value" }), {
    target: { value: "3" },
  });
  flush();
  fireEvent.change(editor.getByRole("combobox", { name: "Limit to" }), {
    target: { value: "items" },
  });
  fireEvent.input(await editor.findByRole("spinbutton", { name: "Limit amount" }), {
    target: { value: "10" },
  });
  flush();
  fireEvent.change(editor.getByRole("combobox", { name: "Selected by" }), {
    target: { value: "highest_rated" },
  });
  flush();
  fireEvent.click(editor.getByRole("checkbox", { name: "Live updating" }));
  await waitFor(() =>
    expect(editor.getByRole<HTMLInputElement>("checkbox", { name: "Live updating" }).checked).toBe(
      false,
    ),
  );
  fireEvent.click(editor.getByRole("button", { name: "Create" }));

  expect(drafts).toEqual([
    {
      kind: "save_smart",
      id: null,
      name: "Weekend",
      parent_id: null,
      rules: {
        rule: {
          kind: "group",
          mode: "all",
          rules: [
            { kind: "compare", column: "title", test: { op: "contains", value: "Blue" } },
            {
              kind: "group",
              mode: "any",
              rules: [
                { kind: "compare", column: "rating", test: { op: "greater_than", value: 3 } },
              ],
            },
          ],
        },
        order: "highest_rated",
        limit: { unit: "items", amount: 10 },
        live: false,
      },
    },
  ]);
});
