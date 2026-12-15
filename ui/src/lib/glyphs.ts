// The drawn numerals of the status boxes: strokes on a grid 4 wide and 6
// high, each point written as two digits, `xy`. A bar starts a new stroke.

const GLYPHS: Record<string, string> = {
  "0": "10 30 41 45 36 16 05 01 10",
  "1": "11 20 26|06 46",
  "2": "01 10 30 41 42 06 46",
  "3": "00 40 22 32 43 45 36 16 05",
  "4": "36 30 04 44",
  "5": "40 00 02 32 43 45 36 06",
  "6": "30 10 01 05 16 36 45 44 33 03",
  "7": "00 40 26",
  "8": "13 02 01 10 30 41 42 33 13 04 05 16 36 45 44 33",
  "9": "43 13 02 01 10 30 41 45 36 16",
  A: "06 02 20 42 46|04 44",
  B: "03 00 30 41 42 33 03 06 36 45 44 33",
  C: "41 30 10 01 05 16 36 45",
  D: "00 30 41 45 36 06 00",
  E: "40 00 06 46|03 33",
  F: "40 00 06|03 33",
  G: "41 30 10 01 05 16 36 45 43 23",
  O: "10 30 41 45 36 16 05 01 10",
  R: "06 00 30 41 42 33 03|23 46",
  b: "00 06 36 45 43 32 02",
  m: "06 02 12 23 26|23 32 42 46",
  "#": "11 15|31 35|02 42|04 44",
  "/": "40 06",
  "±": "02 42|20 24|06 46",
  "↑": "20 26|02 20 42",
  "↓": "20 26|04 26 44",
  "+": "03 43|21 25",
  "−": "03 43",
  "—": "03 43",
  ".": "06 06",
  ":": "02 02|05 05",
};

const NARROW = 0.62;
const GAP = 1.5;

/** The strokes for `text`, or null when a character has no drawing. Digits share one width. */
export function strokes(text: string): { path: string; width: number } | null {
  let x = 0;
  let path = "";
  for (const character of text) {
    const glyph = GLYPHS[character];
    if (glyph == null) return null;
    for (const line of glyph.split("|")) {
      line.split(" ").forEach((point, index) => {
        path += `${index === 0 ? "M" : "L"}${(x + Number(point[0]) * NARROW).toFixed(2)} ${point[1]}`;
      });
    }
    x += (character === "." || character === ":" ? 0 : 4 * NARROW) + GAP;
  }
  return { path, width: Math.max(0, x - GAP) };
}
