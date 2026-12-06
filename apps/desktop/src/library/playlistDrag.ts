export const playlistTrackMime = "application/x-mytunes-tracks+json";
export const playlistSourceMime = "application/x-mytunes-playlist";

export interface PlaylistDrag {
  tracks: string[];
  viewId: string;
  indexes: number[];
}

export function readPlaylistDrag(data: DataTransfer | null): PlaylistDrag | undefined {
  if (!data) return;
  try {
    const value = JSON.parse(data.getData(playlistTrackMime)) as Partial<PlaylistDrag>;
    if (
      typeof value.viewId === "string" &&
      Array.isArray(value.tracks) &&
      Array.isArray(value.indexes) &&
      value.tracks.length > 0 &&
      value.tracks.length === value.indexes.length &&
      value.tracks.every((track) => typeof track === "string" && track.length > 0) &&
      value.indexes.every((index) => Number.isSafeInteger(index) && index >= 0)
    ) {
      return value as PlaylistDrag;
    }
  } catch {
    // Ignore foreign drags and malformed data.
  }
}
