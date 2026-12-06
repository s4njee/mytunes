import 'dart:typed_data';

Uint8List silentWave({int seconds = 3, Map<String, String> info = const {}}) {
  const sampleRate = 8000;
  final pcmLength = seconds * sampleRate * 2;
  final tags = BytesBuilder();
  if (info.isNotEmpty) {
    tags.add('INFO'.codeUnits);
    for (final MapEntry(:key, :value) in info.entries) {
      final chars = [...value.codeUnits, 0];
      tags.add(key.codeUnits);
      tags.add(
        (ByteData(
          4,
        )..setUint32(0, chars.length, Endian.little)).buffer.asUint8List(),
      );
      tags.add(chars);
      if (chars.length.isOdd) tags.addByte(0);
    }
  }
  final metadataSize = tags.length == 0 ? 0 : 8 + tags.length;
  final wave = ByteData(44 + pcmLength + metadataSize);
  final bytes = wave.buffer.asUint8List();
  bytes.setAll(0, 'RIFF'.codeUnits);
  wave.setUint32(4, wave.lengthInBytes - 8, Endian.little);
  bytes.setAll(8, 'WAVEfmt '.codeUnits);
  wave.setUint32(16, 16, Endian.little);
  wave.setUint16(20, 1, Endian.little);
  wave.setUint16(22, 1, Endian.little);
  wave.setUint32(24, sampleRate, Endian.little);
  wave.setUint32(28, sampleRate * 2, Endian.little);
  wave.setUint16(32, 2, Endian.little);
  wave.setUint16(34, 16, Endian.little);
  bytes.setAll(36, 'data'.codeUnits);
  wave.setUint32(40, pcmLength, Endian.little);
  if (metadataSize > 0) {
    final offset = 44 + pcmLength;
    bytes.setAll(offset, 'LIST'.codeUnits);
    wave.setUint32(offset + 4, tags.length, Endian.little);
    bytes.setAll(offset + 8, tags.takeBytes());
  }
  return bytes;
}
