import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import 'cover_art.dart';
import 'src/playback_format.dart';
import 'src/rust/api/device.dart';
import 'src/rust/api/playback.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';

class NowPlaying extends StatelessWidget {
  const NowPlaying({
    super.key,
    required this.track,
    required this.artworkPath,
    required this.paletteIndex,
    required this.events,
    required this.scrubPreview,
    required this.onSeekStep,
    this.ratingMode = false,
    this.rating,
    this.onRateStep,
  });

  final DeviceTrack track;
  final Future<String?>? artworkPath;
  final int paletteIndex;
  final ValueListenable<PlaybackEvent?> events;
  final ValueListenable<int?> scrubPreview;
  final ValueChanged<int> onSeekStep;
  final bool ratingMode;
  final int? rating;
  final ValueChanged<int>? onRateStep;

  /// The mobile engine starts at the handoff's 62% volume.
  static const defaultVolumePercent = 62;

  @override
  Widget build(BuildContext context) {
    final theme = MtTheme.of(context);
    final colors = theme.colors;
    final dark = theme.brightness == Brightness.dark;
    final format = trackFormat(track);
    final title = track.title ?? 'Untitled';
    final radius = BorderRadius.circular(MtRadius.artwork);
    return LayoutBuilder(
      builder: (context, constraints) {
        // Keep the stars and progress bar above the fixed wheel on short
        // displays. Shrink the artwork first, keeping the original sizes when
        // the handoff layout fits.
        final scale = MediaQuery.textScalerOf(context);
        final compact = constraints.maxHeight < 240;
        final gap = compact ? 6.0 : MtSpace.nowPlayingGap - 10;
        final controlPadding = compact ? 4.0 : 10.0;
        final controlGap = compact ? 4.0 : 9.0;
        final controlHeight =
            (ratingMode ? _Rating.starSize : MtSize.progressTrack) +
            scale.scale(MtType.timecode.fontSize!) +
            controlGap +
            controlPadding * 2;
        final volumeHeight = math.max(14.0, scale.scale(10));
        final artSize = math.min(
          MtSize.nowPlayingArt,
          math.min(
            constraints.maxWidth * 0.48,
            math.max(
              56.0,
              constraints.maxHeight -
                  6 -
                  gap * 2 -
                  controlHeight -
                  volumeHeight,
            ),
          ),
        );
        return SingleChildScrollView(
          child: ConstrainedBox(
            constraints: BoxConstraints(minHeight: constraints.maxHeight),
            child: Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: gap,
                children: [
                  Row(
                    crossAxisAlignment: CrossAxisAlignment.end,
                    spacing: 16,
                    children: [
                      SizedBox.square(
                        dimension: artSize,
                        child: DecoratedBox(
                          decoration: BoxDecoration(
                            borderRadius: radius,
                            boxShadow: [
                              dark
                                  ? const CssBoxShadow(
                                      color: Color(0x80000000),
                                      offset: Offset(0, 14),
                                      blurRadius: 30,
                                    )
                                  : const CssBoxShadow(
                                      color: Color(0x2E141E2D),
                                      offset: Offset(0, 10),
                                      blurRadius: 24,
                                    ),
                            ],
                          ),
                          child: CoverArt(
                            artworkPath: artworkPath,
                            caption: track.album ?? title,
                            paletteIndex: paletteIndex,
                            width: artSize,
                            radius: radius,
                            captionInset: 11,
                          ),
                        ),
                      ),
                      Expanded(
                        child: Padding(
                          padding: const EdgeInsets.only(bottom: 4),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                title,
                                maxLines: compact
                                    ? (artSize >= 104 ? 2 : 1)
                                    : 3,
                                overflow: TextOverflow.ellipsis,
                                style: MtType.nowPlayingTitle,
                              ),
                              if (track.artist case final artist?) ...[
                                const SizedBox(height: 5),
                                Text(
                                  artist,
                                  maxLines: compact ? 1 : 2,
                                  overflow: TextOverflow.ellipsis,
                                  style: MtType.artist.copyWith(
                                    color: colors.textSecondary,
                                  ),
                                ),
                              ],
                              if (format != null &&
                                  (!compact || artSize >= 80)) ...[
                                const SizedBox(height: 9),
                                Text(
                                  format,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: MtType.formatBadge.copyWith(
                                    color: colors.accent,
                                  ),
                                ),
                              ],
                            ],
                          ),
                        ),
                      ),
                    ],
                  ),
                  if (ratingMode)
                    _Rating(
                      stars: rating,
                      onStep: onRateStep,
                      padding: controlPadding,
                      gap: controlGap,
                    )
                  else
                    ListenableBuilder(
                      listenable: Listenable.merge([events, scrubPreview]),
                      builder: (context, _) {
                        final event = events.value;
                        final position = event?.trackId == track.id
                            ? event!.positionMs.toInt()
                            : 0;
                        return _Progress(
                          position: scrubPreview.value ?? position,
                          duration: track.durationMs?.toInt() ?? 0,
                          onSeekStep: onSeekStep,
                          padding: controlPadding,
                          gap: controlGap,
                        );
                      },
                    ),
                  ValueListenableBuilder(
                    valueListenable: events,
                    builder: (context, event, _) => _Volume(
                      percent: event?.volumePercent ?? defaultVolumePercent,
                    ),
                  ),
                ],
              ),
            ),
          ),
        );
      },
    );
  }
}

class _Rating extends StatelessWidget {
  const _Rating({
    required this.stars,
    required this.onStep,
    required this.padding,
    required this.gap,
  });

  static const starSize = 29.0;

  final int? stars;
  final ValueChanged<int>? onStep;
  final double padding;
  final double gap;

  static String _description(int count) =>
      count == 0 ? 'Unrated' : '$count of 5 stars';

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    final count = stars;
    return Semantics(
      container: true,
      excludeSemantics: true,
      slider: count != null,
      label: 'Song rating',
      value: count == null ? 'Unavailable' : _description(count),
      increasedValue: count != null && count < 5
          ? _description(count + 1)
          : null,
      decreasedValue: count != null && count > 0
          ? _description(count - 1)
          : null,
      onIncrease: count != null && count < 5 ? () => onStep?.call(1) : null,
      onDecrease: count != null && count > 0 ? () => onStep?.call(-1) : null,
      child: Padding(
        padding: EdgeInsets.symmetric(vertical: padding),
        child: Column(
          spacing: gap,
          children: [
            Row(
              mainAxisAlignment: MainAxisAlignment.center,
              spacing: 8,
              children: [
                for (var i = 0; i < 5; i++)
                  CustomPaint(
                    size: const Size.square(starSize),
                    painter: _RatingStar(
                      filled: i < (count ?? 0),
                      color: i < (count ?? 0)
                          ? colors.accent
                          : colors.textCount,
                    ),
                  ),
              ],
            ),
            Text(
              count == null ? '—' : _description(count).toUpperCase(),
              style: MtType.timecode.copyWith(color: colors.textTimecode),
            ),
          ],
        ),
      ),
    );
  }
}

class _RatingStar extends CustomPainter {
  const _RatingStar({required this.filled, required this.color});

  final bool filled;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final center = size.center(Offset.zero);
    final radius = size.shortestSide / 2 - 2;
    final star = Path();
    for (var i = 0; i < 10; i++) {
      final angle = i * math.pi / 5 - math.pi / 2;
      final distance = i.isEven ? radius : radius * 0.44;
      final x = center.dx + distance * math.cos(angle);
      final y = center.dy + distance * math.sin(angle);
      if (i == 0) {
        star.moveTo(x, y);
      } else {
        star.lineTo(x, y);
      }
    }
    star.close();
    canvas.drawPath(
      star,
      Paint()
        ..color = color
        ..style = filled ? PaintingStyle.fill : PaintingStyle.stroke
        ..strokeWidth = 1.5
        ..strokeJoin = StrokeJoin.round,
    );
  }

  @override
  bool shouldRepaint(_RatingStar oldDelegate) =>
      oldDelegate.filled != filled || oldDelegate.color != color;
}

class _Progress extends StatelessWidget {
  const _Progress({
    required this.position,
    required this.duration,
    required this.onSeekStep,
    required this.padding,
    required this.gap,
  });

  final int position;
  final int duration;
  final ValueChanged<int> onSeekStep;
  final double padding;
  final double gap;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    final known = duration > 0;
    final elapsed = known ? position.clamp(0, duration) : position;
    final clock = MtType.timecode.copyWith(color: colors.textTimecode);
    return Semantics(
      container: true,
      excludeSemantics: true,
      slider: known,
      label: 'Playback position',
      value: known
          ? '${trackTime(elapsed)} elapsed, ${trackTime(duration - elapsed)} remaining'
          : '${trackTime(elapsed)} elapsed',
      onIncrease: known && elapsed < duration - 1 ? () => onSeekStep(1) : null,
      onDecrease: known && elapsed > 0 ? () => onSeekStep(-1) : null,
      increasedValue: known && elapsed < duration - 1
          ? trackTime((elapsed + 4000).clamp(0, duration - 1))
          : null,
      decreasedValue: known && elapsed > 0
          ? trackTime((elapsed - 4000).clamp(0, duration - 1))
          : null,
      child: Padding(
        padding: EdgeInsets.symmetric(vertical: padding),
        child: Column(
          spacing: gap,
          children: [
            ClipRRect(
              borderRadius: BorderRadius.circular(MtRadius.progress),
              child: SizedBox(
                height: MtSize.progressTrack,
                width: double.infinity,
                child: ColoredBox(
                  color: colors.trackInactive,
                  child: FractionallySizedBox(
                    widthFactor: known ? elapsed / duration : 0,
                    alignment: Alignment.centerLeft,
                    child: ColoredBox(color: colors.accent),
                  ),
                ),
              ),
            ),
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Text(trackTime(elapsed), style: clock),
                if (known)
                  Text('-${trackTime(duration - elapsed)}', style: clock),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _Volume extends StatelessWidget {
  const _Volume({required this.percent});

  final int percent;

  @override
  Widget build(BuildContext context) {
    final colors = MtTheme.of(context).colors;
    final bars = MtSize.volumeBars.toInt();
    return Semantics(
      label: 'Volume',
      value: '$percent%',
      excludeSemantics: true,
      child: Row(
        spacing: 10,
        children: [
          Text(
            'VOL',
            style: MtType.volumeLabel.copyWith(color: colors.textQuaternary),
          ),
          Expanded(
            child: SizedBox(
              height: 14,
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.end,
                spacing: MtSize.volumeBarGap,
                children: [
                  for (var i = 0; i < bars; i++)
                    Expanded(
                      child: SizedBox(
                        height: 5 + 2.0 * (i % 3),
                        child: DecoratedBox(
                          decoration: BoxDecoration(
                            color: i * 100 < percent * bars
                                ? colors.accent
                                : colors.trackInactive,
                            borderRadius: BorderRadius.circular(1),
                          ),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }
}
