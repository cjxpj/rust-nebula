<template>
  <div class="temp-dic">
    <div class="temp-dic-bar">
      <span class="temp-dic-title">临时测试词库</span>
      <span class="temp-dic-hint">只存在内存，不写入本地文件</span>
      <button class="temp-dic-run" :disabled="running" @click="run">
        <ElIcon><VideoPlay /></ElIcon>
        <span>{{ running ? '运行中…' : '运行' }}</span>
      </button>
    </div>
    <div class="temp-dic-editor">
      <MonacoEditor v-model="tempDicSource" language="nebula" />
    </div>
    <div v-if="output || error" class="temp-dic-output">
      <pre v-if="output">{{ output }}</pre>
      <pre v-if="error" class="is-error">{{ error }}</pre>
    </div>
  </div>
</template>

<script setup>
import { ref } from 'vue'
import { ElIcon } from 'element-plus'
import { VideoPlay } from '@element-plus/icons-vue'
import MonacoEditor from '@/components/MonacoEditor.vue'
import { apiPost } from '@/api.js'
import { tempDicSource } from '@/tempDic.js'

const running = ref(false)
const output = ref('')
const error = ref('')

// 直接把编辑器里的文本交给后端执行，全程不落盘。
async function run() {
  if (running.value) return
  running.value = true
  output.value = ''
  error.value = ''
  try {
    const data = await apiPost(
      {
        type: 'dic_debug_run',
        data: {
          path: 'private/doc_example.n',
          content: tempDicSource.value,
          trigger: 'main',
          g: {},
          timeout: 15,
        },
      },
      { timeout: 15 * 1000 + 300000 },
    )
    output.value = (data && data.output) || ''
    error.value = (data && (data.compileError || data.error)) || ''
    if (!error.value && data && data.timedOut) error.value = '执行超时，已强制中断'
  } catch (e) {
    error.value = e?.message || '运行失败'
  } finally {
    running.value = false
  }
}
</script>

<style scoped>
.temp-dic {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}

.temp-dic-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 6px 12px;
  border-bottom: 1px solid var(--el-border-color);
}

.temp-dic-title {
  font-size: 13px;
  font-weight: 600;
}

.temp-dic-hint {
  font-size: 12px;
  opacity: 0.6;
}

.temp-dic-run {
  margin-left: auto;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 12px;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  background: var(--el-color-primary);
  color: #fff;
  cursor: pointer;
}

.temp-dic-run:disabled {
  opacity: 0.6;
  cursor: default;
}

.temp-dic-editor {
  flex: 1;
  min-height: 0;
}

.temp-dic-output {
  max-height: 30%;
  overflow: auto;
  padding: 8px 12px;
  border-top: 1px solid var(--el-border-color);
  font-family: ui-monospace, SFMono-Regular, Consolas, monospace;
  font-size: 12px;
}

.temp-dic-output pre {
  margin: 0;
  white-space: pre-wrap;
  word-break: break-all;
}

.temp-dic-output .is-error {
  color: var(--el-color-danger);
}
</style>
