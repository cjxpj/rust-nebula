import { ref } from 'vue'

export const sandboxInject = ref(null)

export const sandboxPlatform = ref('qq')

export function injectSandboxInstance(inst, platform = 'qq') {
  sandboxPlatform.value = platform
  sandboxInject.value = inst
}
