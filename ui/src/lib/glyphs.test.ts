import { strokes } from "./glyphs.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const width = (text: string) => strokes(text)?.width;
check("a running number keeps its width", width("111.11") === width("128.00"));
check("every key name is drawn", ["C#m", "Bbm", "Db", "Em", "F#", "Gm", "Ab", "8A", "12B"].every((key) => strokes(key)));
check("every value sign is drawn", ["+1.59", "−8.00", "0:07.4", "—", "±8", "1/16", "↓1.59", "↑17.59", "OFF", "BAR"].every((value) => strokes(value)));
check("an unknown character is refused", strokes("Am?") === null);

console.log("glyphs ok");
