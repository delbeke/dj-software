<script lang="ts">
  import { onMount } from "svelte";
  import { readDetails, type TrackChange, type TrackDetails } from "./client";
  import Modal from "./Modal.svelte";
  import { COLOURS, type Row } from "./model";

  let {
    rows,
    genres,
    onclose,
    onsave,
  }: {
    rows: Row[];
    genres: string[];
    onclose: () => void;
    onsave: (change: TrackChange) => Promise<void>;
  } = $props();

  type Text = "title" | "artist" | "album" | "genre" | "label" | "comment" | "key" | "year";

  function common(read: (row: Row) => string): { value: string; mixed: boolean } {
    const values = new Set(rows.map(read));
    return values.size === 1 ? { value: [...values][0], mixed: false } : { value: "", mixed: true };
  }

  const readers: Record<Text, (row: Row) => string> = {
    title: (row) => row.title,
    artist: (row) => row.artist,
    album: (row) => row.album,
    genre: (row) => row.genre,
    label: (row) => row.label,
    comment: (row) => row.comment,
    key: (row) => row.musicalKey ?? "",
    year: (row) => (row.year != null ? String(row.year) : ""),
  };

  const initial = Object.fromEntries(
    (Object.keys(readers) as Text[]).map((field) => [field, common(readers[field])]),
  ) as Record<Text, { value: string; mixed: boolean }>;
  const values = $state(Object.fromEntries((Object.keys(readers) as Text[]).map((field) => [field, initial[field].value])) as Record<Text, string>);
  const touched = new Set<Text>();
  const ratingStart = common((row) => String(row.rating));
  let rating = $state(ratingStart.mixed ? -1 : Number(ratingStart.value));
  const colourStart = common((row) => row.colour ?? "");
  let colour = $state<string | null | undefined>(colourStart.mixed ? undefined : colourStart.value || null);
  let busy = $state(false);
  let error = $state("");
  let details = $state<TrackDetails | null>(null);

  const single = $derived(rows.length === 1);

  onMount(() => {
    if (rows.length === 1) {
      readDetails(rows[0].id)
        .then((found) => (details = found))
        .catch(() => {});
    }
  });

  async function save() {
    const change: TrackChange = {};
    for (const name of touched) {
      const value = values[name].trim();
      if (!single && initial[name].mixed && value === "") continue;
      if (value === initial[name].value && !initial[name].mixed) continue;
      if (name === "year") {
        if (value === "") change.year = null;
        else if (/^\d{4}$/.test(value)) change.year = Number(value);
        else {
          error = "A year is four digits.";
          return;
        }
      } else if (name === "key") change.key = value === "" ? null : value;
      else change[name] = value;
    }
    if (rating >= 0 && (ratingStart.mixed || rating !== Number(ratingStart.value))) change.rating = rating;
    if (colour !== undefined && (colourStart.mixed || (colour ?? "") !== colourStart.value)) change.colour = colour;
    if (Object.keys(change).length === 0) {
      onclose();
      return;
    }
    busy = true;
    error = "";
    try {
      await onsave(change);
      onclose();
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "The edit was not saved.";
      busy = false;
    }
  }

  const title = $derived(single ? "Edit track" : `Edit ${rows.length} tracks`);
  const ids = ["title", "artist", "album", "genre", "label", "year", "key"] as const;
  const labels: Record<(typeof ids)[number], string> = {
    title: "Title",
    artist: "Artist",
    album: "Album",
    genre: "Genre",
    label: "Label",
    year: "Year",
    key: "Key",
  };
</script>

<Modal {title} {onclose} onsubmit={save} {busy} wide>
  <div class="fields">
    {#each ids as name}
      <label class:half={name === "year" || name === "key"}>
        <span>{labels[name]}</span>
        <input
          bind:value={values[name]}
          oninput={() => touched.add(name)}
          placeholder={initial[name].mixed ? "Mixed" : name === "key" ? "From analysis" : ""}
          list={name === "genre" ? "genre-list" : undefined}
          inputmode={name === "year" ? "numeric" : undefined}
          spellcheck="false"
        />
      </label>
    {/each}
    <datalist id="genre-list">
      {#each genres as genre}<option value={genre}></option>{/each}
    </datalist>
    <label class="wide">
      <span>Comment</span>
      <textarea
        rows="3"
        bind:value={values.comment}
        oninput={() => touched.add("comment")}
        placeholder={initial.comment.mixed ? "Mixed" : ""}
      ></textarea>
    </label>
    <div class="half">
      <span class="caption">Rating</span>
      <span class="stars big" role="group" aria-label="Rating">
        {#each [1, 2, 3, 4, 5] as star}
          <button type="button" class:on={star <= rating} aria-label="{star} stars" onclick={() => (rating = rating === star ? 0 : star)}>★</button>
        {/each}
        {#if rating < 0}<span class="dim">Mixed</span>{/if}
      </span>
    </div>
    <div class="half">
      <span class="caption">Colour</span>
      <span class="swatches" role="group" aria-label="Colour">
        <button type="button" class="swatch none" class:on={colour === null} aria-label="No colour" onclick={() => (colour = null)}></button>
        {#each COLOURS as choice}
          <button
            type="button"
            class="swatch"
            class:on={colour === choice.value}
            style:background={choice.value}
            aria-label={choice.name}
            title={choice.name}
            onclick={() => (colour = choice.value)}
          ></button>
        {/each}
      </span>
    </div>
  </div>
  {#if details}
    <div class="facts-list">
      {#each details.files as file}
        <p class:missing={!file.present} title={file.path}>{file.path}{file.present ? "" : " (missing)"}</p>
      {/each}
    </div>
  {/if}
  <p class="note">Saved in the library only; the file is not changed. A field you edit keeps your value when the file is scanned again.</p>
  {#if error}<p class="error">{error}</p>{/if}
</Modal>
