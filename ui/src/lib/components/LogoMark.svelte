<script module lang="ts">
	// The logo's three strokes, in its 200x200 viewport: the paths and their widths, so a canvas
	// can draw the mark too (`recapcard.ts`).
	export const WAVES = [
		{ d: 'M24 75C43 75 53 49 69 49C84 49 87 126 100 152C113 126 116 49 131 49C147 49 157 75 176 75', w: 15 },
		{ d: 'M24 104C43 104 52 84 64 84C78 84 86 145 100 170C114 145 122 84 136 84C148 84 157 104 176 104', w: 9 },
		{ d: 'M38 36C58 36 72 50 84 74L100 106L116 74C128 50 142 36 162 36', w: 11 },
	];
	// Kept as a public path for the animated loader.
	export const NOTE = WAVES[0].d;
</script>

<script lang="ts">
	// One-colour version for cover placeholders: inline so it follows the current theme token.
	let { class: className = '' }: { class?: string } = $props();
</script>

<svg viewBox="0 0 200 200" fill="none" aria-hidden="true" class={className}>
	{#each WAVES as { d, w } (d)}
		<path {d} stroke="currentColor" stroke-width={w} stroke-linecap="round" stroke-linejoin="round" />
	{/each}
</svg>
