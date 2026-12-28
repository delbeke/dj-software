import { DEFAULT_BEATS, knownZoom, ZOOM_BEATS, zoomStep } from "./zoom.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

check("plus shows fewer beats", zoomStep(8, 1) === 6);
check("minus shows more beats", zoomStep(8, -1) === 10);
check("the closest level has nothing closer", zoomStep(ZOOM_BEATS[0], 1) === null);
check("the furthest level has nothing further", zoomStep(ZOOM_BEATS[ZOOM_BEATS.length - 1], -1) === null);
check(
  "a step never changes the picture by more than a third",
  ZOOM_BEATS.slice(1).every((level, index) => level / ZOOM_BEATS[index] < 1.34),
);
check("a kept level comes back", knownZoom(12) === 12);
check("anything else is the default", [null, 7, "8", {}].every((kept) => knownZoom(kept) === DEFAULT_BEATS));
