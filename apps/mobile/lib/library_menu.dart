import 'package:flutter/widgets.dart';

import 'pod_navigation.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';
import 'wheel_item_semantics.dart';
import 'wheel_list.dart';

enum LibraryMenuItem {
  music('Music', PodScreen.music),
  shuffleSongs('Shuffle Songs', PodScreen.nowPlaying),
  nowPlaying('Now Playing', PodScreen.nowPlaying),
  playlists('Playlists', PodScreen.browse),
  artists('Artists', PodScreen.browse),
  albums('Albums', PodScreen.albums),
  songs('Songs', PodScreen.songs),
  genres('Genres', PodScreen.browse),
  composers('Composers', PodScreen.browse),
  queue('Queue', PodScreen.queue),
  equalizer('Equalizer', PodScreen.equalizer),
  settings('Settings', PodScreen.settings),
  sync('Sync', PodScreen.sync);

  /// The Menu without the Sync row (no computer paired yet).
  static const unpaired = [
    music,
    shuffleSongs,
    nowPlaying,
    queue,
    equalizer,
    settings,
  ];
  static const musicItems = [
    playlists,
    artists,
    albums,
    songs,
    genres,
    composers,
  ];

  const LibraryMenuItem(this.label, this.destination);
  final String label;
  final PodScreen destination;
}

class LibraryMenu extends StatelessWidget {
  const LibraryMenu({
    super.key,
    required this.selection,
    required this.albums,
    required this.songs,
    required this.queueLength,
    required this.hasPlayed,
    required this.onSelect,
    required this.onActivate,
    this.items = LibraryMenuItem.unpaired,
    this.syncLabel,
    this.syncDetail,
  });

  /// Rows in order; includes [LibraryMenuItem.sync] once a computer is paired.
  final List<LibraryMenuItem> items;

  /// "Sync with `computer`" and its age, for the Sync row.
  final String? syncLabel;
  final String? syncDetail;

  final int selection;
  final int? albums;
  final int? songs;
  final int queueLength;
  final bool hasPlayed;
  final ValueChanged<int> onSelect;
  final ValueChanged<int> onActivate;

  @override
  Widget build(BuildContext context) => WheelList(
    count: items.length,
    selection: selection,
    rowHeight: MtSize.menuRow,
    topPadding: 6,
    itemBuilder: (context, index) {
      final item = items[index];
      return PodMenuRow(
        label: item == LibraryMenuItem.sync
            ? syncLabel ?? item.label
            : item.label,
        detail: item == LibraryMenuItem.sync
            ? syncDetail
            : switch (item) {
                LibraryMenuItem.albums => albums,
                LibraryMenuItem.songs => songs,
                LibraryMenuItem.queue => queueLength,
                _ => null,
              }?.toString(),
        total: items.length,
        selected: index == selection,
        enabled: switch (item) {
          LibraryMenuItem.nowPlaying => hasPlayed,
          LibraryMenuItem.shuffleSongs => (songs ?? 0) > 0,
          _ => true,
        },
        index: index,
        onSelect: () => onSelect(index),
        onActivate: () => onActivate(index),
      );
    },
  );
}

/// A Menu row: dot, label and an optional mono detail, with the theme's
/// selection treatment. Also used for choices in pairing and sync.
class PodMenuRow extends StatelessWidget {
  const PodMenuRow({
    super.key,
    required this.label,
    required this.detail,
    required this.total,
    required this.selected,
    required this.enabled,
    required this.index,
    required this.onSelect,
    required this.onActivate,
    this.flash = false,
  });

  final String label;
  final String? detail;
  final int total;
  final bool selected;
  final bool enabled;
  final int index;
  final VoidCallback onSelect;
  final VoidCallback onActivate;
  final bool flash;

  @override
  Widget build(BuildContext context) {
    final theme = MtTheme.of(context);
    final colors = theme.colors;
    final radius = theme.brightness == Brightness.dark
        ? MtRadius.selectedRowDark
        : MtRadius.selectedRowLight;
    final labelColor = selected ? colors.selectedRowText : colors.textMenu;
    return WheelItemSemantics(
      label: detail == null ? label : '$label, $detail',
      number: index + 1,
      total: total,
      selected: selected,
      enabled: enabled,
      onSelect: onSelect,
      onActivate: onActivate,
      child: DecoratedBox(
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(radius),
          border: flash ? Border.all(color: colors.accent, width: 2) : null,
          color: selected ? colors.selectedRowBg : null,
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: MtSpace.rowPaddingX),
          child: Row(
            spacing: MtSpace.rowGap,
            children: [
              Container(
                width: MtSize.menuDot,
                height: MtSize.menuDot,
                decoration: BoxDecoration(
                  color: selected ? colors.selectedDot : colors.dot,
                  shape: BoxShape.circle,
                ),
              ),
              Expanded(
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: MtType.menuRow.copyWith(
                    color: enabled
                        ? labelColor
                        : labelColor.withValues(alpha: 0.35),
                  ),
                ),
              ),
              if (detail case final value?)
                Text(
                  value,
                  style: MtType.timecode.copyWith(
                    color: selected
                        ? colors.selectedRowSecondary
                        : colors.textCount,
                  ),
                ),
            ],
          ),
        ),
      ),
    );
  }
}
