import { ref } from 'vue'

export const lastImageUrl = ref('')

export function setLastImageUrl(url) {
  lastImageUrl.value = url || ''
}
