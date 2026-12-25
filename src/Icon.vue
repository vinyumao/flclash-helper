<script setup lang="ts">
withDefaults(defineProps<{ name: string; size?: number }>(), { size: 16 })

const paths: Record<string, string> = {
  refresh: 'M20 11a8 8 0 1 0-2 6M20 4v7h-7',
  'arrow-up-right': 'M5 19 19 5M6 5h13v13',
  send: 'M21 3 14 21l-4-7-7-4 18-7ZM10 14 21 3',
  ban: 'M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0ZM5.7 5.7l12.6 12.6',
  check: 'm4 12 5 5L20 6',
  'chevron-left': 'm15 5-7 7 7 7',
  'chevron-right': 'm9 5 7 7-7 7',
  'trash-2': 'M3 6h18M9 6V3h6v3M6 6l1 15h10l1-15M10 10v7m4-7v7',
  copy: 'M8 8h12v13H8z M15 5V3H4v12h1',
  folder: 'M2.5 6a2 2 0 0 1 2-2h5l2.5 3h7.5a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-15a2 2 0 0 1-2-2Z',
  x: 'm6 6 12 12M6 18 18 6',
  plus: 'M12 4v16M4 12h16',
  list: 'M8 6h13M8 12h13M8 18h13M3 6h.2M3 12h.2M3 18h.2',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0ZM15 15l6 6',
  settings: 'M3 7h5m4 0h9M3 17h10m4 0h4M12 7a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM17 17a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z',
}
</script>

<template>
  <svg :width="size" :height="size" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.85" stroke-linejoin="round" stroke-linecap="round" aria-hidden="true">
    <g v-if="name === 'more'" fill="currentColor" stroke="none">
      <circle v-for="x in [4,12,20]" :key="x" :cx="x" cy="12" r="1.8"/>
    </g>
    <path v-else :d="paths[name]"/>
  </svg>
</template>
