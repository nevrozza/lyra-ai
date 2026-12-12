// The viewer accepts self-contained GLB only. Never resolve a supplied URI.
export function checkModel(bytes: ArrayBuffer) {
  const view = new DataView(bytes);
  const u = (offset: number) => view.getUint32(offset, true);
  if (
    bytes.byteLength < 20 ||
    u(0) !== 0x46546c67 ||
    u(4) !== 2 ||
    u(8) !== bytes.byteLength ||
    u(16) !== 0x4e4f534a ||
    u(12) > bytes.byteLength - 20
  )
    throw Error('Ожидается модель GLB 2.0.');
  const json = JSON.parse(new TextDecoder().decode(new Uint8Array(bytes, 20, u(12))), (key, value) => {
    if (key === 'uri') throw Error('Для просмотра нужен GLB со встроенными ресурсами.');
    return value;
  });
  if (!json.scenes?.length) throw Error('В файле нет сцены.');
}
