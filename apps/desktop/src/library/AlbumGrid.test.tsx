import { fireEvent, render, screen } from "@solidjs/testing-library";
import { expect, test, vi } from "vitest";
import { AlbumGrid } from "./AlbumGrid";

test("album browsing mounts only the visible tiles and opens the exact release", async () => {
  const albums = Array.from({ length: 300 }, (_, index) => ({
    key: `release-${index}`,
    title: `Album ${index}`,
    artist: "Example",
    year: 2002,
    artwork_id: null,
  }));
  const select = vi.fn();
  const open = vi.fn();
  render(() => <AlbumGrid albums={albums} onSelect={select} onOpen={open} />);
  const first = (await screen.findByText("Album 0")).closest("button");
  if (!first) throw new Error("Album card is not a button");
  expect(screen.getAllByRole("button").length).toBeLessThan(40);
  fireEvent.click(first);
  fireEvent.dblClick(first);
  expect(select).toHaveBeenCalledWith(albums[0]);
  expect(open).toHaveBeenCalledWith(albums[0]);
  const viewport = screen.getByRole("region", { name: "Albums" });
  fireEvent.scroll(viewport, { target: { scrollTop: 100 * 178 } });
  expect(await screen.findByText("Album 100")).toBeTruthy();
  expect(screen.queryByText("Album 0")).toBeNull();
});
