import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

import 'pod_navigation.dart';
import 'theme/mt_theme.dart';
import 'theme/tokens.g.dart';
import 'wheel_acceleration.dart';
import 'wheel_detents.dart';

/// The fixed labels and buttons surround a freely rotating ring.
class ClickWheel extends StatefulWidget {
  const ClickWheel({
    super.key,
    required this.screen,
    this.playing = false,
    this.eqBand = '60',
    this.onStep,
    this.onDragEnd,
    this.onMenu,
    this.onPrevious,
    this.onNext,
    this.onPlayPause,
    this.onCentre,
    this.onCentreHold,
    this.haptics = true,
    this.onClickSound,
    this.accelerates = false,
    this.centreLabel,
    this.hint,
  });

  final PodScreen screen;
  final bool playing;
  final String? eqBand;

  /// Called for each emitted step with +1 clockwise or -1 counterclockwise.
  /// A physical detent normally emits one step.
  final ValueChanged<int>? onStep;
  final VoidCallback? onDragEnd;
  final VoidCallback? onMenu;
  final VoidCallback? onPrevious;
  final VoidCallback? onNext;
  final VoidCallback? onPlayPause;
  final VoidCallback? onCentre;
  final VoidCallback? onCentreHold;
  final bool haptics;
  final VoidCallback? onClickSound;

  /// Allow a sustained ring drag to emit more than one step per detent.
  final bool accelerates;

  /// Replaces the screen's centre label (for flows outside the library, such
  /// as pairing and syncing).
  final String? centreLabel;

  /// Replaces the screen's hint line under the wheel.
  final String? hint;

  @override
  State<ClickWheel> createState() => _ClickWheelState();
}

const _wheelRadius = MtWheel.diameter / 2;
const _centreRadius = MtWheel.centreButton / 2;
const _wheelCentre = Offset(_wheelRadius, _wheelRadius);
const _buttonDragDegrees = 6.0;

class _ClickWheelState extends State<ClickWheel> {
  int? _pointer;
  _Button? _pressed;
  Offset _down = Offset.zero;
  bool _tapCancelled = false;
  Timer? _centreHold;
  WheelDetents? _drag;
  final _acceleration = WheelAcceleration();
  double _rotation = 0;

  void _pointerDown(PointerDownEvent event) {
    if (_pointer != null || event.buttons != kPrimaryButton) return;
    final position = event.localPosition - _wheelCentre;
    final button = _Button.at(position);
    if (button == null && position.distance > _wheelRadius) return;
    _pointer = event.pointer;
    _down = position;
    _pressed = button;
    _tapCancelled = false;
    final hold = widget.onCentreHold;
    if (button == _Button.centre && hold != null) {
      _centreHold = Timer(const Duration(milliseconds: 600), () {
        if (_pointer != event.pointer || _tapCancelled) return;
        _tapCancelled = true;
        hold();
      });
    }
    if (button == null) {
      setState(() => _drag = WheelDetents(wheelAngle(position)));
    }
  }

  void _pointerMove(PointerMoveEvent event) {
    if (event.pointer != _pointer) return;
    final position = event.localPosition - _wheelCentre;
    final drag = _drag;
    if (drag == null) {
      _checkTapMotion(position);
      return;
    }
    // The angle at the exact centre is undefined.
    if (position == Offset.zero) return;
    final motion = drag.moveTo(wheelAngle(position));
    if (motion.delta != 0) setState(() => _rotation += motion.delta);
    final direction = motion.steps.sign;
    for (var step = 0; step < motion.steps.abs(); step++) {
      final emitted = widget.accelerates
          ? _acceleration.step(event.timeStamp, direction)
          : 1;
      for (var i = 0; i < emitted; i++) {
        if (widget.haptics) unawaited(HapticFeedback.selectionClick());
        widget.onClickSound?.call();
        widget.onStep?.call(direction);
      }
    }
  }

  void _checkTapMotion(Offset position) {
    if ((position - _down).distance > kTouchSlop ||
        (_pressed != _Button.centre &&
            shortestWheelDelta(wheelAngle(_down), wheelAngle(position)).abs() >
                _buttonDragDegrees)) {
      _tapCancelled = true;
      _centreHold?.cancel();
    }
  }

  void _pointerUp(PointerUpEvent event) {
    if (event.pointer != _pointer) return;
    final button = _pressed;
    final position = event.localPosition - _wheelCentre;
    if (button != null) _checkTapMotion(position);
    _finishPointer();
    if (button != null && !_tapCancelled && _Button.at(position) == button) {
      _press(button);
    }
  }

  void _finishPointer() {
    _centreHold?.cancel();
    _acceleration.reset();
    _pointer = null;
    _pressed = null;
    if (_drag != null) {
      setState(() => _drag = null);
      widget.onDragEnd?.call();
    }
  }

  @override
  void didUpdateWidget(ClickWheel oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.screen != widget.screen || widget.onCentreHold == null) {
      _centreHold?.cancel();
    }
    if (oldWidget.screen != widget.screen ||
        oldWidget.accelerates != widget.accelerates) {
      _acceleration.reset();
    }
    if (oldWidget.screen != widget.screen) {
      _pointer = null;
      _pressed = null;
      if (_drag != null) {
        _drag = null;
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) oldWidget.onDragEnd?.call();
        });
      }
    }
  }

  @override
  void dispose() {
    _centreHold?.cancel();
    super.dispose();
  }

  VoidCallback? _action(_Button button) => switch (button) {
    _Button.menu => widget.onMenu,
    _Button.previous => widget.onPrevious,
    _Button.next => widget.onNext,
    _Button.playPause => widget.onPlayPause,
    _Button.centre => widget.onCentre,
  };

  void _press(_Button button) {
    final action = _action(button);
    if (action == null) return;
    if (widget.haptics) unawaited(HapticFeedback.lightImpact());
    action();
  }

  String get _centreLabel => widget.centreLabel ?? _screenCentreLabel;

  String get _screenCentreLabel => switch (widget.screen) {
    PodScreen.menu ||
    PodScreen.music ||
    PodScreen.clearOnTheGo ||
    PodScreen.settings ||
    PodScreen.settingChoice ||
    PodScreen.about ||
    PodScreen.unpairConfirm => 'SELECT',
    PodScreen.nowPlaying => widget.playing ? 'PAUSE' : 'PLAY',
    PodScreen.equalizer =>
      widget.eqBand == null ? 'TOGGLE' : 'BAND ${widget.eqBand}',
    _ => 'PLAY',
  };

  String get _hint => widget.hint ?? _screenHint;

  String get _screenHint => switch (widget.screen) {
    PodScreen.nowPlaying => 'DRAG RING TO SCRUB',
    PodScreen.equalizer when widget.eqBand != null => 'DRAG RING TO SET GAIN',
    _ => 'DRAG RING TO BROWSE',
  };

  Widget _button(_Button button, String label, Widget child) {
    final canTap = _action(button) != null;
    final onLongPress = button == _Button.centre ? widget.onCentreHold : null;
    return Positioned.fromRect(
      rect: button.bounds,
      child: Semantics(
        button: true,
        enabled: canTap || onLongPress != null,
        excludeSemantics: true,
        label: label,
        onTap: canTap ? () => _press(button) : null,
        onLongPress: onLongPress,
        child: child,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = MtTheme.of(context);
    final colors = theme.colors;
    final dragging = _drag != null;
    final glyphColor = colors.textTimecode;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        SizedBox.square(
          dimension: MtWheel.diameter,
          child: MouseRegion(
            cursor: dragging
                ? SystemMouseCursors.grabbing
                : SystemMouseCursors.grab,
            child: Listener(
              behavior: HitTestBehavior.opaque,
              onPointerDown: _pointerDown,
              onPointerMove: _pointerMove,
              onPointerUp: _pointerUp,
              onPointerCancel: (event) {
                if (event.pointer == _pointer) _finishPointer();
              },
              child: Stack(
                clipBehavior: Clip.none,
                children: [
                  Positioned.fill(
                    child: _WheelFace(theme: theme, rotation: _rotation),
                  ),
                  _button(
                    _Button.menu,
                    'Menu',
                    Align(
                      alignment: Alignment.topCenter,
                      child: Padding(
                        padding: const EdgeInsets.only(
                          top: MtWheel.menuLabelTop,
                        ),
                        child: Text(
                          'MENU',
                          style: MtType.wheelMenu.copyWith(
                            color: colors.textTimecode,
                          ),
                        ),
                      ),
                    ),
                  ),
                  _button(
                    _Button.previous,
                    'Previous',
                    _transportGlyph(_TransportMark.previous, glyphColor),
                  ),
                  _button(
                    _Button.next,
                    'Next',
                    _transportGlyph(_TransportMark.next, glyphColor),
                  ),
                  _button(
                    _Button.playPause,
                    'Play/Pause',
                    _transportGlyph(_TransportMark.playPause, glyphColor),
                  ),
                  _button(
                    _Button.centre,
                    _centreLabel == 'SELECT' ? 'Select' : _centreLabel,
                    DecoratedBox(
                      decoration: BoxDecoration(
                        shape: BoxShape.circle,
                        color: colors.centreFace,
                        border: Border.all(color: colors.accentHairline),
                        boxShadow: [
                          theme.brightness == Brightness.dark
                              ? const CssBoxShadow(
                                  color: Color(0x99000000),
                                  offset: Offset(0, 4),
                                  blurRadius: 14,
                                )
                              : const CssBoxShadow(
                                  color: Color(0x33141E2D),
                                  offset: Offset(0, 2),
                                  blurRadius: 9,
                                ),
                        ],
                      ),
                      child: Center(
                        child: Text(
                          _centreLabel,
                          style: MtType.wheelCentre.copyWith(
                            color: colors.accent,
                          ),
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
        const SizedBox(height: MtSpace.deckGap),
        Text(
          _hint,
          style: MtType.wheelHint.copyWith(
            color: dragging ? colors.accent : colors.textHint,
          ),
        ),
      ],
    );
  }
}

enum _TransportMark { previous, next, playPause }

Widget _transportGlyph(_TransportMark mark, Color color) => Center(
  child: CustomPaint(
    size: const Size(38, 16),
    painter: _TransportGlyph(mark, color),
  ),
);

/// Draws the transport symbols independently of the platform's font fallback.
class _TransportGlyph extends CustomPainter {
  const _TransportGlyph(this.mark, this.color);

  final _TransportMark mark;
  final Color color;

  void _triangle(
    Canvas canvas,
    Paint ink,
    double left,
    double width,
    double height,
  ) {
    canvas.drawPath(
      Path()
        ..moveTo(left, 0.5 - height / 2)
        ..lineTo(left + width, 0.5)
        ..lineTo(left, 0.5 + height / 2)
        ..close(),
      ink,
    );
  }

  @override
  void paint(Canvas canvas, Size size) {
    final ink = Paint()..color = color;
    canvas.save();
    canvas.translate(size.width / 2, size.height / 2);
    if (mark == _TransportMark.playPause) {
      _triangle(canvas, ink, -16.5, 8.5, 8);
      canvas.drawRect(const Rect.fromLTWH(6.5, -6, 3.5, 12.5), ink);
      canvas.drawRect(const Rect.fromLTWH(15, -6, 3.5, 12.5), ink);
    } else {
      if (mark == _TransportMark.previous) canvas.scale(-1, 1);
      _triangle(canvas, ink, -13.5, 9, 9);
      _triangle(canvas, ink, 4.5, 9, 9);
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_TransportGlyph oldDelegate) =>
      mark != oldDelegate.mark || color != oldDelegate.color;
}

enum _Button {
  menu(
    Rect.fromLTWH(
      MtWheel.menuHitInsetX,
      MtWheel.menuHitTop,
      MtWheel.diameter - 2 * MtWheel.menuHitInsetX,
      MtWheel.menuHitHeight,
    ),
  ),
  previous(
    Rect.fromLTWH(
      0,
      MtWheel.sideHitTop,
      MtWheel.sideHitSize,
      MtWheel.sideHitSize,
    ),
  ),
  next(
    Rect.fromLTWH(
      MtWheel.diameter - MtWheel.sideHitSize,
      MtWheel.sideHitTop,
      MtWheel.sideHitSize,
      MtWheel.sideHitSize,
    ),
  ),
  playPause(
    Rect.fromLTWH(
      MtWheel.bottomHitInsetX,
      MtWheel.diameter - MtWheel.bottomHitHeight,
      MtWheel.diameter - 2 * MtWheel.bottomHitInsetX,
      MtWheel.bottomHitHeight,
    ),
  ),
  centre(
    Rect.fromLTWH(
      _wheelRadius - _centreRadius,
      _wheelRadius - _centreRadius,
      MtWheel.centreButton,
      MtWheel.centreButton,
    ),
  );

  const _Button(this.bounds);

  final Rect bounds;

  static _Button? at(Offset fromCentre) {
    if (fromCentre.distance < _centreRadius) return centre;
    final point = fromCentre + _wheelCentre;
    for (final button in values) {
      if (button != centre && button.bounds.contains(point)) return button;
    }
    return null;
  }
}

class _WheelFace extends StatelessWidget {
  const _WheelFace({required this.theme, required this.rotation});

  final MtTheme theme;
  final double rotation;

  @override
  Widget build(BuildContext context) {
    final colors = theme.colors;
    final dark = theme.brightness == Brightness.dark;
    // CSS measures the angle clockwise from up. Project the corners of the
    // square onto that direction to match the handoff's gradient stops.
    const angle = MtWheel.gradientAngleDeg * math.pi / 180;
    final x = math.sin(angle);
    final y = -math.cos(angle);
    final span = x.abs() + y.abs();
    return DecoratedBox(
      decoration: BoxDecoration(
        shape: BoxShape.circle,
        boxShadow: [
          dark
              ? const CssBoxShadow(
                  color: Color(0x73000000),
                  offset: Offset(0, 10),
                  blurRadius: 26,
                )
              : const CssBoxShadow(
                  color: Color(0x29141E2D),
                  offset: Offset(0, 8),
                  blurRadius: 18,
                ),
        ],
      ),
      child: ClipOval(
        child: CustomPaint(
          foregroundPainter: _InsetShading(dark),
          child: Transform.rotate(
            angle: rotation * math.pi / 180,
            child: DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment(-x * span, -y * span),
                  end: Alignment(x * span, y * span),
                  colors: [colors.wheelStart, colors.wheelMid, colors.wheelEnd],
                  stops: const [0, MtWheel.gradientMidStop, 1],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _InsetShading extends CustomPainter {
  const _InsetShading(this.dark);

  final bool dark;

  @override
  void paint(Canvas canvas, Size size) {
    final circle = Path()..addOval(Offset.zero & size);
    final top = Path.combine(
      PathOperation.difference,
      circle,
      circle.shift(const Offset(0, 1)),
    );
    final bottom = Path.combine(
      PathOperation.difference,
      circle,
      circle.shift(const Offset(0, -1)),
    );
    canvas.drawPath(
      top,
      Paint()..color = dark ? const Color(0x1CFFFFFF) : const Color(0xFFFFFFFF),
    );
    canvas.drawPath(
      bottom,
      Paint()..color = dark ? const Color(0x80000000) : const Color(0x2414171A),
    );
  }

  @override
  bool shouldRepaint(_InsetShading oldDelegate) => dark != oldDelegate.dark;
}
