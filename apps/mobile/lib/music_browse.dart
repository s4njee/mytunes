import 'package:flutter/widgets.dart';

import 'library_menu.dart';
import 'src/rust/api/device.dart';
import 'sync_screens.dart';
import 'theme/tokens.g.dart';
import 'track_list.dart';
import 'wheel_list.dart';

typedef BrowseLoader = Future<MusicBrowsePage> Function();
typedef BrowseTracks = Future<List<DeviceTrack>> Function();

class MusicBrowseRow {
  const MusicBrowseRow(this.label, this.open, {this.count, this.albumTracks});

  final String label;
  final BrowseLoader open;
  final int? count;
  final BrowseTracks? albumTracks;
}

/// One level of the Music tree. Held on its own navigation entry so going
/// back can reveal the same collection and the same selected row.
class MusicBrowsePage {
  const MusicBrowsePage.groups(
    this.title,
    this.rows, {
    this.alphabetical = false,
  }) : tracks = null,
       onTheGo = false;
  const MusicBrowsePage.songs(
    this.title,
    this.tracks, {
    this.alphabetical = false,
    this.onTheGo = false,
  }) : rows = const [];

  final String title;
  final List<MusicBrowseRow> rows;
  final List<DeviceTrack>? tracks;
  final bool alphabetical;
  final bool onTheGo;
  int get trackCount => tracks?.length ?? 0;
  bool get canClear => onTheGo && trackCount > 0;
  int get count =>
      tracks == null ? rows.length : trackCount + (canClear ? 1 : 0);
}

class MusicBrowser {
  const MusicBrowser(this._library);

  final DeviceLibrary _library;

  Future<MusicBrowsePage> groups(
    BrowseFacet facet, {
    BrowseFilter filter = const BrowseFilter(),
    String? title,
  }) async {
    final groups = await _library.browseGroups(facet: facet, filter: filter);
    return MusicBrowsePage.groups(
      title ??
          switch (facet) {
            BrowseFacet.artist => 'Artists',
            BrowseFacet.genre => 'Genres',
            BrowseFacet.composer => 'Composers',
          },
      [
        for (final group in groups)
          MusicBrowseRow(
            group.name,
            () => switch (facet) {
              BrowseFacet.genre => groupsForGenre(group.name),
              BrowseFacet.artist => albums(
                group.name,
                BrowseFilter(artist: group.name, genre: filter.genre),
              ),
              BrowseFacet.composer => albums(
                group.name,
                BrowseFilter(composer: group.name),
              ),
            },
            count: group.trackCount,
          ),
      ],
      alphabetical: true,
    );
  }

  Future<MusicBrowsePage> groupsForGenre(String genre) => groups(
    BrowseFacet.artist,
    filter: BrowseFilter(genre: genre),
    title: genre,
  );

  Future<MusicBrowsePage> albums(String title, BrowseFilter filter) async {
    final albums = await _library.browseAlbums(filter: filter);
    return MusicBrowsePage.groups(title, [
      MusicBrowseRow('All Songs', () => songs('All Songs', filter)),
      for (final album in albums)
        MusicBrowseRow(
          album.id.title,
          () => songs(album.id.title, filter, album: album.id),
          count: album.trackCount,
          albumTracks: () =>
              _library.browseSongs(filter: filter, album: album.id),
        ),
    ], alphabetical: true);
  }

  Future<MusicBrowsePage> songs(
    String title,
    BrowseFilter filter, {
    AlbumId? album,
  }) async => MusicBrowsePage.songs(
    title,
    await _library.browseSongs(filter: filter, album: album),
    alphabetical: album == null,
  );

  Future<MusicBrowsePage> playlists({
    String? parent,
    String title = 'Playlists',
  }) async {
    final playlists = await _library.playlists();
    return MusicBrowsePage.groups(title, [
      if (parent == null)
        MusicBrowseRow(
          'On-The-Go',
          () async => MusicBrowsePage.songs(
            'On-The-Go',
            List.of(await _library.onTheGoTracks()),
            onTheGo: true,
          ),
        ),
      for (final playlist in playlists)
        if (playlist.parentId == parent)
          MusicBrowseRow(
            playlist.name,
            playlist.kind == 'folder'
                ? () =>
                      this.playlists(parent: playlist.id, title: playlist.name)
                : () async => MusicBrowsePage.songs(
                    playlist.name,
                    await _library.playlistTracks(id: playlist.id),
                  ),
            count: playlist.kind == 'folder' ? null : playlist.trackCount,
          ),
    ]);
  }
}

/// Reuses the wheel row treatments from Menu and Queue.
class MusicBrowseList extends StatelessWidget {
  const MusicBrowseList({
    super.key,
    required this.page,
    required this.selection,
    required this.onSelect,
    required this.onActivate,
    this.flashIndex,
  });

  final MusicBrowsePage page;
  final int selection;
  final ValueChanged<int> onSelect;
  final ValueChanged<int> onActivate;
  final int? flashIndex;

  @override
  Widget build(BuildContext context) {
    if (page.count == 0) {
      return PodMessage(
        title: page.onTheGo ? 'On-The-Go is empty' : 'No items',
        body: page.onTheGo
            ? 'Hold the centre button on a song or album to add it.'
            : 'There is no music in this list yet.',
      );
    }
    final tracks = page.tracks;
    return WheelList(
      count: page.count,
      selection: selection,
      rowHeight: tracks == null ? MtSize.menuRow : MtSize.queueRow,
      topPadding: tracks == null ? 6 : 8,
      itemBuilder: (context, index) => tracks == null || index == tracks.length
          ? PodMenuRow(
              label: tracks == null ? page.rows[index].label : 'Clear Playlist',
              detail: tracks == null
                  ? page.rows[index].count?.toString()
                  : null,
              total: page.count,
              selected: selection == index,
              flash: flashIndex == index,
              enabled: true,
              index: index,
              onSelect: () => onSelect(index),
              onActivate: () => onActivate(index),
            )
          : TrackRow(
              track: tracks[index],
              number: index + 1,
              total: page.count,
              selected: selection == index,
              flash: flashIndex == index,
              onSelect: () => onSelect(index),
              onActivate: () => onActivate(index),
            ),
    );
  }
}
