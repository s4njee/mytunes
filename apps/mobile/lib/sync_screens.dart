import 'package:flutter/widgets.dart';

import 'library_menu.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';

/// Building blocks for pairing (E9.S2) and syncing (E9.S4). They only
/// recombine existing tokens and components: the Now Playing title and artist
/// styles, Menu rows, and the Now Playing progress track.

/// A short statement with an optional explanation, top-aligned in the display.
class PodMessage extends StatelessWidget {
  const PodMessage({super.key, required this.title, this.body});

  final String title;
  final String? body;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    final scaler = MediaQuery.textScalerOf(context);
    final titleStyle = MtType.nowPlayingTitle.copyWith(
      color: colors.textPrimary,
    );
    final bodyStyle = MtType.artist.copyWith(color: colors.textSecondary);
    return LayoutBuilder(
      builder: (context, constraints) {
        // On short displays (small phones, large text) the title ellipsizes
        // and the explanation fades out or drops, so choices stay visible.
        final room = constraints.maxHeight - MtSpace.nowPlayingGap;
        int? titleLines;
        var showBody = body != null;
        if (room.isFinite) {
          final titleLine =
              scaler.scale(titleStyle.fontSize!) * titleStyle.height!;
          // Not even one line fits: step aside for the choices.
          if (room < titleLine) return const SizedBox.shrink();
          titleLines = (room / titleLine).floor();
          final painter = TextPainter(
            text: TextSpan(text: title, style: titleStyle),
            textDirection: Directionality.of(context),
            textScaler: scaler,
            maxLines: titleLines,
          )..layout(maxWidth: constraints.maxWidth);
          final bodyLine =
              scaler.scale(bodyStyle.fontSize!) * bodyStyle.height!;
          showBody &= room - painter.height - MtSpace.rowGap >= bodyLine;
          painter.dispose();
        }
        return Padding(
          padding: const EdgeInsets.only(top: MtSpace.nowPlayingGap),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            spacing: MtSpace.rowGap,
            children: [
              Text(
                title,
                maxLines: titleLines,
                overflow: titleLines == null ? null : TextOverflow.ellipsis,
                style: titleStyle,
              ),
              if (showBody)
                Flexible(
                  child: Text(
                    body!,
                    overflow: TextOverflow.fade,
                    style: bodyStyle,
                  ),
                ),
            ],
          ),
        );
      },
    );
  }
}

/// Stacks a display's parts with the Now Playing gap. A [PodMessage] gives up
/// height first, so choices and the viewfinder stay visible on small phones.
class PodStack extends StatelessWidget {
  const PodStack({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    spacing: MtSpace.nowPlayingGap,
    children: [
      for (final child in children)
        child is PodMessage ? Flexible(child: child) : child,
    ],
  );
}

/// Choices shown as Menu rows; the wheel moves `selection`.
class PodChoices extends StatelessWidget {
  const PodChoices({
    super.key,
    required this.choices,
    required this.selection,
    this.onSelect,
    this.onActivate,
  });

  final List<String> choices;
  final int selection;
  final ValueChanged<int>? onSelect;
  final ValueChanged<int>? onActivate;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final (index, label) in choices.indexed)
        SizedBox(
          height: MtSize.menuRow,
          child: PodMenuRow(
            label: label,
            detail: null,
            total: choices.length,
            selected: index == selection,
            enabled: true,
            index: index,
            onSelect: () => onSelect?.call(index),
            onActivate: () => onActivate?.call(index),
          ),
        ),
    ],
  );
}

/// The camera frame for scanning the desktop's pairing code. `preview` is the
/// live camera feed; without one the frame shows the deck colour.
class ScanViewfinder extends StatelessWidget {
  const ScanViewfinder({super.key, this.preview});

  final Widget? preview;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    return Center(
      child: AspectRatio(
        aspectRatio: 1,
        child: ClipRRect(
          borderRadius: BorderRadius.circular(MtRadius.artwork),
          child: Stack(
            fit: StackFit.expand,
            children: [
              preview ?? ColoredBox(color: colors.well),
              CustomPaint(painter: _Brackets(colors.accent)),
            ],
          ),
        ),
      ),
    );
  }
}

class _Brackets extends CustomPainter {
  _Brackets(this.color);

  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final paint = Paint()
      ..color = color
      ..strokeWidth = 3
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round;
    const inset = 18.0;
    final arm = size.shortestSide * 0.16;
    final l = inset, t = inset, r = size.width - inset, b = size.height - inset;
    for (final (x, y, dx, dy) in [
      (l, t, 1.0, 1.0),
      (r, t, -1.0, 1.0),
      (l, b, 1.0, -1.0),
      (r, b, -1.0, -1.0),
    ]) {
      canvas
        ..drawLine(Offset(x, y), Offset(x + dx * arm, y), paint)
        ..drawLine(Offset(x, y), Offset(x, y + dy * arm), paint);
    }
  }

  @override
  bool shouldRepaint(_Brackets old) => old.color != color;
}

/// The sync screen's body: "Do not disconnect.", progress and the current track.
class SyncProgressView extends StatelessWidget {
  const SyncProgressView({
    super.key,
    required this.filesDone,
    required this.filesTotal,
    required this.bytesDone,
    required this.bytesTotal,
    this.albumsReady,
    this.albumsTotal,
    this.currentTitle,
    this.currentArtist,
  });

  final int filesDone;
  final int filesTotal;
  final int bytesDone;
  final int bytesTotal;
  final int? albumsReady;
  final int? albumsTotal;
  final String? currentTitle;
  final String? currentArtist;

  static String _count(int value) {
    final digits = value.toString();
    final out = StringBuffer();
    for (var i = 0; i < digits.length; i++) {
      if (i > 0 && (digits.length - i) % 3 == 0) out.write(',');
      out.write(digits[i]);
    }
    return out.toString();
  }

  static String _gb(int bytes) => (bytes / 1e9).toStringAsFixed(1);

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    final fraction = bytesTotal == 0
        ? 0.0
        : (bytesDone / bytesTotal).clamp(0.0, 1.0);
    final meta = MtType.timecode.copyWith(color: colors.textTimecode);
    return Padding(
      padding: const EdgeInsets.only(top: MtSpace.nowPlayingGap),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            'Do not disconnect.',
            style: MtType.nowPlayingTitle.copyWith(color: colors.textPrimary),
          ),
          const SizedBox(height: MtSpace.nowPlayingGap),
          ClipRRect(
            borderRadius: BorderRadius.circular(MtRadius.progress),
            child: SizedBox(
              height: MtSize.progressTrack,
              child: Stack(
                fit: StackFit.expand,
                children: [
                  ColoredBox(color: colors.trackInactive),
                  FractionallySizedBox(
                    alignment: Alignment.centerLeft,
                    widthFactor: fraction,
                    child: ColoredBox(color: colors.accent),
                  ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 9),
          Row(
            children: [
              Expanded(
                child: Text(
                  'Copying ${_count(filesDone)} of ${_count(filesTotal)}',
                  style: meta,
                ),
              ),
              Text('${_gb(bytesDone)} of ${_gb(bytesTotal)} GB', style: meta),
            ],
          ),
          if (currentTitle case final title?) ...[
            const SizedBox(height: MtSpace.nowPlayingGap),
            Text(
              title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: MtType.queueTitle.copyWith(color: colors.textTitle),
            ),
            if (currentArtist case final artist?)
              Text(
                artist,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: MtType.artist.copyWith(color: colors.textSecondary),
              ),
          ],
          if (albumsReady != null && albumsTotal != null) ...[
            const SizedBox(height: MtSpace.nowPlayingGap),
            Text(
              '${_count(albumsReady!)} of ${_count(albumsTotal!)} albums ready to play',
              style: MtType.meta.copyWith(color: colors.textTertiary),
            ),
          ],
        ],
      ),
    );
  }
}
