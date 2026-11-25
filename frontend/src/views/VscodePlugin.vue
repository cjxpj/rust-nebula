<template>
  <div class="vscode-plugin">
    <div class="page-header">
      <ElButton :icon="Refresh" :loading="loading" @click="load">刷新</ElButton>
    </div>

    <div class="plugin-hero">
      <div class="hero-icon">
        <ElIcon :size="30"><Cpu /></ElIcon>
      </div>
      <div class="hero-main">
        <div class="hero-title">
          <h2>Rust Nebula</h2>
          <ElTag v-if="info.version" size="small" effect="plain">v{{ info.version }}</ElTag>
          <ElTag size="small" type="info" effect="plain">nebula.n-language</ElTag>
        </div>
        <p class="hero-desc">
          Nebula 词库语言支持：语法高亮、预编译诊断、断点调试、格式化、补全、悬停、跳转、重命名与规则检查。
        </p>
        <div class="hero-tags">
          <span v-for="f in FEATURES" :key="f">{{ f }}</span>
        </div>
      </div>
    </div>

    <section class="card">
      <div class="card-head">
        <h3>检测到的编辑器</h3>
        <span class="hint">只检测各编辑器的用户扩展目录；下载 vsix 后在编辑器里用「从 VSIX 安装」导入。</span>
      </div>

      <div v-if="loading && !targets.length" class="state-panel">
        <ElIcon class="is-loading" :size="24"><Loading /></ElIcon>
        <span>正在检测已安装的编辑器…</span>
      </div>
      <div v-else class="target-list">
        <div
          v-for="t in targets"
          :key="t.id"
          class="target"
          :class="{ muted: !isOk(t.exists) }"
        >
          <div class="target-main">
            <div class="target-title">
              <span>{{ t.title }}</span>
            </div>
            <div class="target-dir" :title="t.dir">{{ t.dir || '未找到用户目录，无法定位扩展目录' }}</div>
          </div>
          <div class="target-state">
            <ElTag v-if="isOk(t.installed)" size="small" type="success" effect="light">
              已装{{ t.version ? ' v' + t.version : '' }}
            </ElTag>
            <ElTag v-else-if="isOk(t.exists)" size="small" type="info" effect="plain">未安装</ElTag>
            <ElTag v-else size="small" type="info" effect="plain">未检测到</ElTag>
          </div>
        </div>
      </div>

      <div class="actions">
        <ElButton
          type="primary"
          :icon="Download"
          :loading="downloading"
          :disabled="!info.file"
          @click="download"
        >
          下载插件
        </ElButton>
        <span v-if="info.file" class="actions-hint">
          安装包 {{ shortFile }} · {{ fmtSize(info.size) }}
        </span>
        <span v-else-if="!loading" class="actions-hint warn">
          未找到安装包：管理面板库内缺少 vscode/*.vsix
        </span>
      </div>
    </section>

    <section class="card tips">
      <h3>说明</h3>
      <ul>
        <li>页面只做检测：读取各编辑器的用户扩展目录（<code>~/.vscode/extensions</code>、<code>~/.trae-cn/extensions</code> 等）里是否已有 <code>n-language-*</code>。</li>
        <li>点「下载插件」保存 <code>.vsix</code>，在编辑器里执行「扩展 → … → 从 VSIX 安装」即可，不需要管理员权限。</li>
        <li>安装包随管理面板库一起释放与升级；升级面板库后回来重新下载即可更新插件。</li>
      </ul>
    </section>
  </div>
</template>

<script setup>
import { ref, computed, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { Refresh, Loading, Download, Cpu } from '@element-plus/icons-vue'

const FEATURES = ['语法高亮', '.wn 网页词库', '预编译诊断', '断点调试', '格式化', '补全 / 跳转', '规则检查']

const info = ref({})
const targets = ref([])
const loading = ref(false)
const downloading = ref(false)

const shortFile = computed(() => {
  const p = String(info.value.file || '')
  return p.split(/[\\/]/).pop() || p
})

function isOk(v) {
  return v === true || v === 'true'
}

function fmtSize(n) {
  const v = Number(n) || 0
  if (!v) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB']
  let x = v
  let i = 0
  while (x >= 1024 && i < units.length - 1) {
    x /= 1024
    i++
  }
  return `${i === 0 ? x : x.toFixed(1)} ${units[i]}`
}

async function load() {
  loading.value = true
  try {
    const d = await apiPost({ type: 'vscode_plugin_info' })
    info.value = d || {}
    targets.value = Array.isArray(d?.targets) ? d.targets : []
  } catch (e) {
    console.error('读取 VS Code 插件信息失败:', e)
    ElMessage.error('读取插件信息失败：' + (e?.message || e))
    targets.value = []
  } finally {
    loading.value = false
  }
}

function b64ToBlob(b64) {
  const bin = atob(String(b64 || ''))
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
  return new Blob([bytes], { type: 'application/octet-stream' })
}

async function download() {
  if (!info.value.file) return ElMessage.warning('没有可下载的安装包')
  downloading.value = true
  try {
    const d = await apiPost({ type: 'vscode_plugin_download' }, { timeout: 60000 })
    if (!d?.data) throw new Error(d?.error || '下载内容为空')
    const name = d.name || shortFile.value || 'nebula-extension.vsix'
    const url = URL.createObjectURL(b64ToBlob(d.data))
    const a = document.createElement('a')
    a.href = url
    a.download = name
    document.body.appendChild(a)
    a.click()
    a.remove()
    URL.revokeObjectURL(url)
    ElMessage.success(`已开始下载 ${name}`)
  } catch (e) {
    console.error('下载 VS Code 插件失败:', e)
    ElMessage.error('下载失败：' + (e?.message || e))
  } finally {
    downloading.value = false
  }
}

onMounted(load)
</script>

<style scoped>
.vscode-plugin {
  width: 100%;
  padding: 32px;
  box-sizing: border-box;
}

.page-header {
  display: flex;
  justify-content: flex-end;
  margin-bottom: 12px;
}

.plugin-hero {
  display: flex;
  gap: 18px;
  align-items: flex-start;
  padding: 20px;
  margin-bottom: 16px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-light);
  border-radius: 14px;
}

.hero-icon {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 60px;
  height: 60px;
  border-radius: 14px;
  background: linear-gradient(135deg, rgba(64, 158, 255, 0.18), rgba(103, 194, 58, 0.14));
  color: var(--el-color-primary);
}

.hero-main {
  min-width: 0;
}

.hero-title {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
}

.hero-title h2 {
  margin: 0;
  font-size: 18px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.hero-desc {
  margin: 8px 0 10px;
  font-size: 13px;
  line-height: 1.7;
  color: var(--el-text-color-regular);
}

.hero-tags {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.hero-tags span {
  padding: 2px 8px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  background: var(--el-fill-color-light);
  border-radius: 999px;
}

.card {
  padding: 18px 20px;
  margin-bottom: 16px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-light);
  border-radius: 14px;
}

.card-head {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 12px;
  align-items: baseline;
  margin-bottom: 12px;
}

.card h3 {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.hint {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.state-panel {
  display: flex;
  gap: 10px;
  align-items: center;
  justify-content: center;
  padding: 48px 24px;
  color: var(--el-text-color-secondary);
  border: 1px dashed var(--el-border-color);
  border-radius: 12px;
}

.target-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.target {
  display: flex;
  gap: 12px;
  align-items: center;
  padding: 12px 14px;
  text-align: left;
  background: var(--el-fill-color-blank);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
}

.target.muted {
  opacity: 0.75;
}

.target-main {
  flex: 1;
  min-width: 0;
}

.target-title {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  align-items: center;
  font-size: 14px;
  font-weight: 500;
  color: var(--el-text-color-primary);
}

.target-dir {
  margin-top: 3px;
  overflow: hidden;
  font-family: 'Menlo', 'Monaco', 'Consolas', 'Courier New', monospace;
  font-size: 11px;
  color: var(--el-text-color-secondary);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.target-state {
  flex-shrink: 0;
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  align-items: center;
  margin-top: 16px;
}

.actions-hint {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.actions-hint.warn {
  color: var(--el-color-warning);
}

.tips ul {
  padding-left: 18px;
  margin: 0;
  font-size: 13px;
  line-height: 1.9;
  color: var(--el-text-color-regular);
}

.tips code {
  padding: 1px 5px;
  font-size: 12px;
  background: var(--el-fill-color-light);
  border-radius: 4px;
}

@media (max-width: 768px) {
  .vscode-plugin {
    padding: 16px;
  }

  .plugin-hero {
    flex-direction: column;
  }

  .target {
    align-items: flex-start;
  }

  .target-state {
    align-self: center;
  }
}
</style>
