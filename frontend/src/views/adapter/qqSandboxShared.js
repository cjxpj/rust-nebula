import { ref } from 'vue'

// QQ 列表「沙箱测试」注入的实例信息（跨组件传递到独立沙箱测试页面）
export const sandboxInject = ref(null)

// 当前沙箱测试的机器人平台：qq / napcat / feishu / yunhu / secluded
export const sandboxPlatform = ref('qq')

export function injectSandboxInstance(inst, platform = 'qq') {
  sandboxPlatform.value = platform
  sandboxInject.value = inst
}
