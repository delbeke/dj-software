import type { AutoplayLive } from "./api.ts";
import { follows, isPaused, leaves, leftText, nextBox, overText, placeText, progress, waitsForAutoplay } from "./autoplay.ts";

function check(name: string, ok: boolean) {
  if (!ok) throw new Error(name);
}

const next = { title: "Second Orbit", artist: "Ada", deck: 1, faderDown: false };
const auto = (extra: Partial<AutoplayLive> = {}): AutoplayLive => ({
  playlistId: 1, name: "Warm-up", index: 3, total: 8, before: 50, length: 40, after: 110, deck: 0, trackId: 7, title: "Low Tide", artist: "Nell",
  next, theirs: false, repeat: true, stopping: false, over: null, ...extra,
});
const finished = auto({ over: { why: "finished" } });

check("the place in the list", placeText(auto()) === "Warm-up · 4 of 8");
check("a track that left the list has no place", placeText(auto({ index: null })) === "Warm-up");
check("ended", placeText(finished) === "Warm-up · Ended");
check("who took over", overText({ why: "taken", deck: 1 }) === "Deck 2 took over");

check("next", nextBox(auto()).label === "Next on deck 2" && nextBox(auto()).state === "idle");
const down = nextBox(auto({ next: { ...next, deck: 0, faderDown: true } }));
check("a closed fader warns on the deck to open", down.state === "warn" && down.label === "Next on deck 2" && down.note === "Fader down");
const yours = nextBox(auto({ theirs: true, next: { ...next, deck: 0 } }));
check("the DJ's deck is no warning", yours.state === "idle" && yours.label === "Next on deck 1" && yours.note === "Deck 2 is yours");
check("stops", nextBox(auto({ next: null, stopping: true })).text === "Stops after this track");
check("the last one", nextBox(auto({ next: null })).text === "This is the last track");

check("its deck is followed", follows(auto(), 0) && !follows(auto(), 1));
check("the last track is not", !follows(auto({ next: null }), 0) && !follows(finished, 0) && !follows(null, 0));
check("the other deck waits", waitsForAutoplay(auto(), 1) && !waitsForAutoplay(auto(), 0));
check("not when it is the DJ's", !waitsForAutoplay(auto({ theirs: true }), 1) && !waitsForAutoplay(null, 1));

check("silent decks", leaves(null, [false, false]));
check("the DJ plays", !leaves(null, [true, false]) && !leaves(finished, [false, true]));
check("autoplay plays, and fades one out", leaves(auto(), [true, true]));
check("both play", !leaves(auto({ theirs: true }), [true, true]) && leaves(auto({ theirs: true }), [true, false]));

const live = { trackId: 7, position: 480_000, duration: 1_920_000, sampleRate: 48_000, playing: true };
check("the time left in the playlist", progress(auto(), live).left === 140 && progress(auto(), live).gone === 0.3);
check("the deck knows the length best", progress(auto({ length: 0 }), live).left === 140);
const other = progress(auto(), { ...live, trackId: 8 });
check("another track is on the deck", other.left === 150 && other.gone === 0.25);
check("no length is known", progress(auto({ before: 0, length: 0, after: 0 }), { ...live, duration: 0 }).left === null);
check("the time", leftText(139.9) === "2:19" && leftText(11_560) === "3:12:40" && leftText(null) === "—");
check("paused", isPaused({ ...live, playing: false }) && !isPaused(live));
check("the end is not a pause", !isPaused({ ...live, playing: false, position: 1_920_000 }));

console.log("autoplay ok");
