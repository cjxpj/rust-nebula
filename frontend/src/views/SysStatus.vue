<template>
  <div class="page">
    <svg class="water-defs" width="0" height="0" aria-hidden="true">
      <defs>
        <filter id="dialWaterRipple" x="-25%" y="-25%" width="150%" height="150%">
          <feTurbulence type="fractalNoise" baseFrequency="0.014 0.065" numOctaves="2" seed="4" result="noise">
            <animate
              attributeName="baseFrequency"
              dur="7s"
              values="0.014 0.065;0.019 0.09;0.011 0.05;0.014 0.065"
              repeatCount="indefinite"
            />
          </feTurbulence>
          <feDisplacementMap in="SourceGraphic" in2="noise" scale="14" xChannelSelector="R" yChannelSelector="G">
            <animate attributeName="scale" dur="5s" values="14;17;12;14" repeatCount="indefinite" />
          </feDisplacementMap>
        </filter>
      </defs>
    </svg>
    <div class="page-header">
      <div class="refresh-row">
        <span v-if="lastUpdate && !isMobile" class="last-update">更新于 {{ lastUpdate }}</span>
        <ElDropdown @command="onIntervalCommand">
          <ElButton :icon="Refresh" :size="isMobile ? 'small' : 'default'">
            {{ intervalLabel }}
            <ElIcon class="el-icon--right"><ArrowDown /></ElIcon>
          </ElButton>
          <template #dropdown>
            <ElDropdownMenu>
              <ElDropdownItem command="ultra">极高</ElDropdownItem>
              <ElDropdownItem command="high">高</ElDropdownItem>
              <ElDropdownItem command="normal">常规</ElDropdownItem>
              <ElDropdownItem command="low">低</ElDropdownItem>
              <ElDropdownItem command="paused" divided>已暂停</ElDropdownItem>
            </ElDropdownMenu>
          </template>
        </ElDropdown>
        <ElButton
          :icon="RefreshRight"
          :loading="checkingUpdate"
          :size="isMobile ? 'small' : 'default'"
          @click="checkUpdate"
        >
          检测更新
        </ElButton>
      </div>
    </div>

    <div class="stat-grid">
      <div class="stat-card glow-load">
        <div class="stat-dial" :style="{ '--dial-size': dialSize + 'px' }">
          <ElProgress
            type="dashboard"
            :percentage="Math.min(100, Math.round(smoothOverall))"
            :width="dialSize"
            :stroke-width="dialStroke"
            color="#a855f7"
          >
            <template #default>
              <span class="dial-value load-color">{{ percentText(smoothOverall) }}</span>
              <span class="dial-label">系统负载</span>
            </template>
          </ElProgress>
          <div class="dial-reflect" aria-hidden="true">
            <div class="dial-reflect-inner">
              <ElProgress
                type="dashboard"
                :percentage="Math.min(100, Math.round(smoothOverall))"
                :width="dialSize"
                :stroke-width="dialStroke"
                color="#a855f7"
                :show-text="false"
              />
              <div class="reflect-text">
                <span class="dial-value load-color">{{ percentText(smoothOverall) }}</span>
                <span class="dial-label">系统负载</span>
              </div>
            </div>
          </div>
        </div>
        <div class="stat-detail">权重：CPU 50% · 内存 30% · IO 20%</div>
      </div>

      <div class="stat-card glow-cpu">
        <div class="stat-dial" :style="{ '--dial-size': dialSize + 'px' }">
          <ElProgress
            type="dashboard"
            :percentage="Math.min(100, Math.round(smoothCpu))"
            :width="dialSize"
            :stroke-width="dialStroke"
            color="#409eff"
          >
            <template #default>
              <span class="dial-value cpu-color">{{ percentText(smoothCpu) }}</span>
              <span class="dial-label">CPU 使用率</span>
            </template>
          </ElProgress>
          <div class="dial-reflect" aria-hidden="true">
            <div class="dial-reflect-inner">
              <ElProgress
                type="dashboard"
                :percentage="Math.min(100, Math.round(smoothCpu))"
                :width="dialSize"
                :stroke-width="dialStroke"
                color="#409eff"
                :show-text="false"
              />
              <div class="reflect-text">
                <span class="dial-value cpu-color">{{ percentText(smoothCpu) }}</span>
                <span class="dial-label">CPU 使用率</span>
              </div>
            </div>
          </div>
        </div>
        <div class="stat-detail">
          {{ cpu.cores }} 核心<span v-if="!isMobile"> · {{ cpu.model || '未知型号' }}</span><span v-if="cpuTemp > 0"> · {{ cpuTemp.toFixed(0) }}℃</span>
        </div>
      </div>

      <div class="stat-card glow-mem">
        <div class="stat-dial" :style="{ '--dial-size': dialSize + 'px' }">
          <ElProgress
            type="dashboard"
            :percentage="Math.min(100, Math.round(smoothMem))"
            :width="dialSize"
            :stroke-width="dialStroke"
            color="#67c23a"
          >
            <template #default>
              <span class="dial-value mem-color">{{ percentText(smoothMem) }}</span>
              <span class="dial-label">内存使用率</span>
            </template>
          </ElProgress>
          <div class="dial-reflect" aria-hidden="true">
            <div class="dial-reflect-inner">
              <ElProgress
                type="dashboard"
                :percentage="Math.min(100, Math.round(smoothMem))"
                :width="dialSize"
                :stroke-width="dialStroke"
                color="#67c23a"
                :show-text="false"
              />
              <div class="reflect-text">
                <span class="dial-value mem-color">{{ percentText(smoothMem) }}</span>
                <span class="dial-label">内存使用率</span>
              </div>
            </div>
          </div>
        </div>
        <div class="stat-detail">
          {{ formatBytes(mem.used) }} / {{ formatBytes(mem.total) }}
        </div>
      </div>

      <div class="stat-card glow-disk">
        <div class="stat-dial" :style="{ '--dial-size': dialSize + 'px' }">
          <ElProgress
            type="dashboard"
            :percentage="Math.min(100, Math.round(smoothDiskIo))"
            :width="dialSize"
            :stroke-width="dialStroke"
            color="#e6a23c"
          >
            <template #default>
              <span class="dial-value disk-color">{{ percentText(smoothDiskIo) }}</span>
              <span class="dial-label">磁盘 IO</span>
            </template>
          </ElProgress>
          <div class="dial-reflect" aria-hidden="true">
            <div class="dial-reflect-inner">
              <ElProgress
                type="dashboard"
                :percentage="Math.min(100, Math.round(smoothDiskIo))"
                :width="dialSize"
                :stroke-width="dialStroke"
                color="#e6a23c"
                :show-text="false"
              />
              <div class="reflect-text">
                <span class="dial-value disk-color">{{ percentText(smoothDiskIo) }}</span>
                <span class="dial-label">磁盘 IO</span>
              </div>
            </div>
          </div>
        </div>
        <div class="stat-detail">
          读 {{ formatRate(diskIo.read_rate) }} · 写 {{ formatRate(diskIo.write_rate) }}
        </div>
      </div>
    </div>

    <div class="panel-card">
      <ElDescriptions :column="isMobile ? 1 : 3" border :size="isMobile ? 'small' : 'default'">
        <ElDescriptionsItem label="主机名">{{ host.hostname || '-' }}</ElDescriptionsItem>
        <ElDescriptionsItem label="架构">{{ host.arch || '-' }}</ElDescriptionsItem>
        <ElDescriptionsItem label="操作系统">{{ host.platform || host.os || '-' }}</ElDescriptionsItem>
      </ElDescriptions>
      <ElDescriptions :column="isMobile ? 1 : 2" border :size="isMobile ? 'small' : 'default'" style="margin-top: 12px">
        <ElDescriptionsItem label="星云运行时间">
          <span class="run-time-value">{{ fmtRunTime(runTime) }}</span>
        </ElDescriptionsItem>
        <ElDescriptionsItem label="系统正常运行时间">{{ fmtUptime(host.uptime) }}</ElDescriptionsItem>
      </ElDescriptions>
    </div>

    <div class="panel-card">
      <div class="disk-table-wrap">
        <ElTable :data="disk" :size="isMobile ? 'small' : 'default'" empty-text="暂无磁盘信息">
          <ElTableColumn label="挂载点" min-width="100">
            <template #default="{ row }">
              {{ row.mount }}
              <ElTag v-if="appMount && row.mount === appMount" size="small" type="primary" effect="dark">星云</ElTag>
            </template>
          </ElTableColumn>
          <ElTableColumn v-if="!isMobile" prop="fs_type" label="文件系统" min-width="80" />
          <ElTableColumn label="容量" :width="isMobile ? 85 : 110">
            <template #default="{ row }">{{ formatBytes(row.total) }}</template>
          </ElTableColumn>
          <ElTableColumn label="已用" :width="isMobile ? 85 : 110">
            <template #default="{ row }">{{ formatBytes(row.used) }}</template>
          </ElTableColumn>
          <ElTableColumn label="使用率" min-width="140">
            <template #default="{ row }">
              <div class="disk-usage-cell">
                <ElProgress
                  :percentage="Math.min(100, Math.round(row.percent))"
                  :stroke-width="isMobile ? 5 : 8"
                  :show-text="false"
                  :status="row.percent >= 90 ? 'exception' : row.percent >= 75 ? 'warning' : ''"
                />
                <span class="disk-usage-text">{{ percentText(row.percent) }}</span>
              </div>
            </template>
          </ElTableColumn>
        </ElTable>
      </div>
    </div>

    <ElDialog
      v-model="updateDialogVisible"
      title="检测更新"
      :width="isMobile ? '92%' : 460"
    >
      <template v-if="updateInfo">
        <div v-if="updateInfo.error" class="update-error">
          <ElAlert :title="updateInfo.error || '更新检测失败'" type="error" show-icon :closable="false" />
          <p v-if="updateInfo.current" style="margin-top: 12px; color: #909399;">你当前版本：{{ updateInfo.current }}</p>
        </div>
        <template v-else>
        <ElDescriptions :column="1" border size="small">
          <ElDescriptionsItem label="当前版本">{{ updateInfo.current || '-' }}</ElDescriptionsItem>
          <ElDescriptionsItem label="最新版本">
            {{ updateInfo.latest || '-' }}
            <ElTag v-if="updateInfo.update" type="danger" size="small" effect="dark" class="update-tag">有新版本</ElTag>
            <ElTag v-else type="success" size="small" effect="dark" class="update-tag">已是最新版本</ElTag>
          </ElDescriptionsItem>
        </ElDescriptions>
        <ElAlert
          v-if="updateInfo.update && updateInfo.big_update"
          title="检测到重大版本更新，请前往下载页面手动下载最新版本"
          type="warning"
          show-icon
          :closable="false"
          class="update-big-tip"
        />
        <div v-if="updateInfo.update && updateInfo.notes" class="update-notes">
          <h4>更新说明</h4>
          <ElScrollbar height="200px">
            <div class="update-notes-content">{{ updateInfo.notes }}</div>
          </ElScrollbar>
        </div>
        </template>
      </template>

      <div v-if="downloadActive" class="update-progress">
        <ElProgress
          :percentage="updateProgress?.percent || 0"
          :status="progressStatus"
          :stroke-width="16"
        />
        <div class="update-progress-text">
          <span>{{ progressText }}</span>
          <span class="update-progress-pct">{{ updateProgress?.percent || 0 }}%</span>
        </div>
        <ElAlert
          v-if="updateProgress?.status === 'failed' && updateProgress?.error"
          :title="updateProgress.error"
          type="error"
          show-icon
          :closable="false"
          style="margin-top: 8px"
        />
      </div>

      <template #footer>
        <ElButton @click="updateDialogVisible = false">关闭</ElButton>
        <ElButton
          v-if="updateInfo?.update && (updateInfo.down_url || updateInfo.url)"
          tag="a"
          :href="updateInfo.down_url || updateInfo.url"
          target="_blank"
        >
          前往下载页面
        </ElButton>
        <ElButton
          v-if="updateInfo?.update && updateInfo.down_url && !updateInfo.big_update && !downloadActive"
          type="primary"
          @click="doOnlineUpdate"
        >
          一键更新
        </ElButton>
        <ElButton v-if="isDownloading" type="warning" @click="pauseUpdate">暂停</ElButton>
        <ElButton v-if="isPaused" type="primary" @click="resumeUpdate">继续下载</ElButton>
        <ElButton v-if="updateProgress?.status === 'failed'" type="primary" @click="resumeUpdate">重试</ElButton>
      </template>
    </ElDialog>

    <div class="restart-fab">
      <ElButton
        type="danger"
        :icon="RefreshLeft"
        :loading="restarting"
        :size="isMobile ? 'small' : 'default'"
        @click="restartServer"
      >
        重启
      </ElButton>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { Refresh, ArrowDown, RefreshRight, RefreshLeft } from '@element-plus/icons-vue'
import { useTransition } from '@vueuse/core'
import { apiPost, onPush, onWsStatusChange } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const lastUpdate = ref('')
const status = ref({
  cpu: { percent: 0, cores: 0, model: '' },
  mem: { total: 0, used: 0, free: 0, percent: 0 },
  disk: [],
  disk_io: { read_rate: 0, write_rate: 0, percent: 0 },
  host: { hostname: '', os: '', platform: '', arch: '', uptime: 0 },
  overall_load: 0,
  cpu_temp: 0,
  app_mount: '',
  run_time: 0,
  start_ts: 0,
})

const cpu = computed(() => status.value.cpu)
const mem = computed(() => status.value.mem)
const disk = computed(() => status.value.disk)
const diskIo = computed(() => status.value.disk_io)
const host = computed(() => status.value.host)
const runTime = ref(0)
let runTimeStartTs = 0
let runTimeTimer = null

// 按服务端启动时刻每秒本地推算，不随轮询快照重置基准，秒数严格逐秒递增
function tickRunTime() {
  if (!runTimeStartTs) return
  runTime.value = Math.max(0, Math.floor(Date.now() / 1000) - runTimeStartTs)
}

// 启动时刻来自服务端 start_ts；服务重启后该值变化，据此重新锚定
function setRunTime(startTs) {
  const n = Number(startTs) || 0
  if (!n) return
  runTimeStartTs = Math.floor(n)
  tickRunTime()
}
const cpuTemp = computed(() => status.value.cpu_temp || 0)
const appMount = computed(() => status.value.app_mount || '')

const smoothOverall = useTransition(() => status.value.overall_load || 0, { duration: 600 })
const smoothCpu = useTransition(() => status.value.cpu.percent, { duration: 600 })
const smoothMem = useTransition(() => status.value.mem.percent, { duration: 600 })
const smoothDiskIo = useTransition(() => status.value.disk_io.percent, { duration: 600 })

// 圆盘尺寸：桌面大一些、手机端收紧，保证两列布局不挤
const dialSize = computed(() => (isMobile.value ? 118 : 168))
const dialStroke = computed(() => (isMobile.value ? 9 : 12))

// ================= 工具函数 =================
function formatBytes(bytes) {
  if (!bytes) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  const i = Math.floor(Math.log(bytes) / Math.log(1024))
  return `${(bytes / Math.pow(1024, i)).toFixed(1)} ${units[i]}`
}

function percentText(v) {
  const n = Number(v)
  if (!isFinite(n) || n < 0) return '0%'
  return `${Math.round(n)}%`
}

// 速率格式化为 KB/s / MB/s
function formatRate(kbps) {
  const n = Number(kbps) || 0
  if (n < 1) return `${n.toFixed(2)} KB/s`
  if (n < 1024) return `${n.toFixed(1)} KB/s`
  return `${(n / 1024).toFixed(2)} MB/s`
}

function fmtUptime(seconds) {
  if (!seconds) return '-'
  const d = Math.floor(seconds / 86400)
  const h = Math.floor((seconds % 86400) / 3600)
  const m = Math.floor((seconds % 3600) / 60)
  if (d > 0) return `${d} 天 ${h} 小时 ${m} 分钟`
  if (h > 0) return `${h} 小时 ${m} 分钟`
  return `${m} 分钟`
}

// 精确到秒的星云运行时间格式化
function fmtRunTime(seconds) {
  const n = Math.floor(Number(seconds) || 0)
  if (n <= 0) return '0 秒'
  const d = Math.floor(n / 86400)
  const h = Math.floor((n % 86400) / 3600)
  const m = Math.floor((n % 3600) / 60)
  const s = n % 60
  if (d > 0) return `${d} 天 ${h} 小时 ${m} 分 ${s} 秒`
  if (h > 0) return `${h} 小时 ${m} 分 ${s} 秒`
  if (m > 0) return `${m} 分 ${s} 秒`
  return `${s} 秒`
}

let timer = null
const INTERVAL_OPTIONS = [
  { key: 'ultra', label: '极高', ms: 300 },
  { key: 'high', label: '高', ms: 500 },
  { key: 'normal', label: '常规', ms: 3000 },
  { key: 'low', label: '低', ms: 4000 },
  { key: 'paused', label: '已暂停', ms: 0 },
]
const intervalKey = ref('normal')
const intervalLabel = computed(
  () => INTERVAL_OPTIONS.find(o => o.key === intervalKey.value)?.label || '常规'
)

let polling = false

async function loadStatus() {
  if (polling) return
  polling = true
  try {
    const data = await apiPost({ type: 'get_sys_status' })
    if (data && data.cpu) {
      status.value = data
      lastUpdate.value = new Date().toLocaleTimeString()
      setRunTime(data.start_ts)
    }
  } catch (e) {
    console.error('获取系统状态失败:', e)
  } finally {
    polling = false
  }
}

function startAuto() {
  stopAuto()
  const opt = INTERVAL_OPTIONS.find(o => o.key === intervalKey.value)
  if (!opt || opt.ms <= 0) return
  timer = setInterval(loadStatus, opt.ms)
}

function stopAuto() {
  if (timer) clearInterval(timer)
  timer = null
  polling = false
}

// 切换更新速度
function onIntervalCommand(key) {
  intervalKey.value = key
  const opt = INTERVAL_OPTIONS.find(o => o.key === key)
  if (opt && opt.ms > 0) {
    loadStatus()
    startAuto()
    ElMessage.success(`更新速度已切换为：${opt.label}`)
  } else {
    stopAuto()
    ElMessage.info('刷新已暂停')
  }
}

onMounted(() => {
  loadStatus()
  startAuto()
  if (runTimeTimer) clearInterval(runTimeTimer)
  runTimeTimer = setInterval(tickRunTime, 1000)
  bindUpdatePush()
  bindReloadAfterUpdate()
})

onUnmounted(() => {
  stopAuto()
  if (runTimeTimer) clearInterval(runTimeTimer)
  runTimeTimer = null
  stopUpdatePolling()
  if (unsubUpdatePush) unsubUpdatePush()
  unsubUpdatePush = null
  if (unsubWsStatus) unsubWsStatus()
  unsubWsStatus = null
})

const restarting = ref(false)

// 重启服务：二次确认后请求后端重启，期间服务短暂中断。
async function restartServer() {
  if (restarting.value) return
  try {
    await ElMessageBox.confirm(
      '重启后所有服务会短暂中断，正在进行中的任务与连接将被中断，确定要重启吗？',
      '重启提示',
      { confirmButtonText: '确定重启', cancelButtonText: '取消', type: 'warning' }
    )
  } catch (e) {
    if (e !== 'cancel') console.error('重启确认框异常:', e)
    return
  }
  restarting.value = true
  try {
    await apiPost({ type: 'restart_server' }, { noRetry: true })
    ElMessage.success('服务正在重启，请稍候...')
  } catch (e) {
    console.error('重启服务失败:', e)
    ElMessage.error('重启服务失败: ' + (e.message || '未知错误'))
  } finally {
    restarting.value = false
  }
}

const checkingUpdate = ref(false)
const updateDialogVisible = ref(false)
const updateInfo = ref(null)
const updateProgress = ref(null)

const downloadActive = computed(() => {
  const s = updateProgress.value?.status
  return ['preparing', 'downloading', 'paused', 'completed', 'failed', 'installing'].includes(s)
})
const isDownloading = computed(() => {
  const s = updateProgress.value?.status
  return s === 'preparing' || s === 'downloading'
})
const isPaused = computed(() => updateProgress.value?.status === 'paused')

const progressStatus = computed(() => {
  const s = updateProgress.value?.status
  if (s === 'failed') return 'exception'
  if (s === 'completed' || s === 'installing') return 'success'
  if (s === 'paused') return 'warning'
  return ''
})

const progressText = computed(() => {
  const p = updateProgress.value
  if (!p) return ''
  const size = `${formatBytes(p.downloaded)} / ${formatBytes(p.total)}`
  switch (p.status) {
    case 'preparing': return '正在准备...'
    case 'downloading': return size
    case 'paused': return `已暂停 · ${size}`
    case 'completed': return '下载完成，正在处理...'
    case 'installing': return '下载完成，即将重启...'
    case 'failed': return '下载失败'
    default: return ''
  }
})

async function checkUpdate() {
  if (checkingUpdate.value) return
  checkingUpdate.value = true
  try {
    const data = await apiPost({ type: 'check_update' })
    updateInfo.value = data
    updateDialogVisible.value = true
    if (data.error) {
      ElMessage.warning(data.error || '检测更新失败')
    } else {
      refreshUpdateStatus()
    }
  } catch (e) {
    console.error('检测更新失败:', e)
    ElMessage.error('检测更新失败: ' + (e.message || '未知错误'))
  } finally {
    checkingUpdate.value = false
  }
}

async function doOnlineUpdate() {
  if (downloadActive.value) return
  try {
    const resp = await apiPost({ type: 'online_update' })
    if (resp && resp.status) updateProgress.value = resp
  } catch (e) {
    console.error('在线更新失败:', e)
    ElMessage.error('在线更新失败: ' + (e.message || '未知错误'))
  }
}

async function pauseUpdate() {
  try {
    const resp = await apiPost({ type: 'pause_update' })
    if (resp && resp.status) updateProgress.value = resp
  } catch (e) {
    ElMessage.error('暂停失败: ' + (e.message || '未知错误'))
  }
}

async function resumeUpdate() {
  try {
    const resp = await apiPost({ type: 'resume_update' })
    if (resp && resp.status) updateProgress.value = resp
  } catch (e) {
    ElMessage.error('继续下载失败: ' + (e.message || '未知错误'))
  }
}

async function refreshUpdateStatus() {
  try {
    const resp = await apiPost({ type: 'get_update_status' })
    if (resp) updateProgress.value = resp
  } catch (e) {  }
}

let updatePollTimer = null
function startUpdatePolling() {
  stopUpdatePolling()
  updatePollTimer = setInterval(refreshUpdateStatus, 2000)
}
function stopUpdatePolling() {
  if (updatePollTimer) clearInterval(updatePollTimer)
  updatePollTimer = null
}
watch(downloadActive, (active) => {
  if (active) startUpdatePolling()
  else stopUpdatePolling()
})

let unsubUpdatePush = null
function bindUpdatePush() {
  if (unsubUpdatePush) return
  unsubUpdatePush = onPush((msg) => {
    if (msg.type === 'update_progress') {
      const data = msg.data || {}
      updateProgress.value = {
        status: data.status,
        total: data.total,
        downloaded: data.downloaded,
        percent: data.percent,
        error: data.error,
      }
    }
  })
}

let unsubWsStatus = null
function bindReloadAfterUpdate() {
  if (unsubWsStatus) return
  unsubWsStatus = onWsStatusChange((connected) => {
    if (!connected) return
    const st = updateProgress.value?.status
    if (st !== 'installing' && st !== 'completed') return
    updateDialogVisible.value = false
    ElMessage.success('更新完成，正在加载新版本...')
    setTimeout(() => location.reload(), 600)
  })
}
</script>

<style scoped>
.page {
  width: 100%;
}

.run-time-value {
  color: var(--el-color-primary);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.page-header {
  margin-bottom: 24px;
  display: flex;
  align-items: center;
  justify-content: flex-end;
  flex-wrap: wrap;
  gap: 8px;
}

.refresh-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.last-update {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.restart-fab {
  position: fixed;
  right: 24px;
  bottom: 24px;
  z-index: 20;
}

.stat-grid {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 16px;
  margin-bottom: 16px;
}

.stat-card {
  padding: 12px 0 66px;
  text-align: center;
}

.stat-dial {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
}

.stat-dial::before {
  content: '';
  position: absolute;
  top: calc(var(--dial-size) / 2);
  left: 50%;
  width: calc(var(--dial-size) * 0.82);
  aspect-ratio: 1;
  transform: translate(-50%, -50%);
  border-radius: 50%;
  background: radial-gradient(
    circle,
    rgba(var(--dial-glow) / 0.26) 0%,
    rgba(var(--dial-glow) / 0.1) 48%,
    transparent 72%
  );
  filter: blur(8px);
  pointer-events: none;
}

.stat-dial :deep(.el-progress) {
  position: relative;
  z-index: 1;
}

/* 允许光晕超出 SVG 视口，避免被裁成方形 */
.stat-dial :deep(.el-progress-circle svg) {
  overflow: visible;
}

.water-defs {
  position: absolute;
  width: 0;
  height: 0;
  overflow: hidden;
  pointer-events: none;
}

.dial-reflect {
  position: absolute;
  top: calc(100% + 4px);
  left: 0;
  right: 0;
  z-index: 0;
  width: var(--dial-size);
  height: 136px;
  margin: 0 auto;
  overflow: hidden;
  pointer-events: none;
  user-select: none;
  opacity: 0.82;
  /* 水倒影：镜像落在圆环正下方水面，后移并略作透视压扁，像贴着水面往后倒 */
  transform-origin: top center;
  transform: perspective(200px) rotateX(-26deg);
  -webkit-mask-image: linear-gradient(
    to bottom,
    rgba(0, 0, 0, 0.88) 0%,
    rgba(0, 0, 0, 0.6) 42%,
    rgba(0, 0, 0, 0.32) 72%,
    transparent 100%
  );
  mask-image: linear-gradient(
    to bottom,
    rgba(0, 0, 0, 0.88) 0%,
    rgba(0, 0, 0, 0.6) 42%,
    rgba(0, 0, 0, 0.32) 72%,
    transparent 100%
  );
}

.dial-reflect-inner {
  position: relative;
  transform: scaleY(-1);
  /* 用 SVG 湍流位移做水波扰动，再轻微柔化 */
  filter: url(#dialWaterRipple) blur(0.9px);
  animation: dial-water-sway 4.5s ease-in-out infinite;
}

/* 水面轻晃：叠一层很轻的水平漂移与斜切，配合滤镜里的湍流变化 */
@keyframes dial-water-sway {
  0%,
  100% {
    transform: scaleY(-1) translateX(0) skewX(0deg);
  }
  50% {
    transform: scaleY(-1) translateX(1.5px) skewX(0.7deg);
  }
}

@media (prefers-reduced-motion: reduce) {
  .dial-reflect-inner {
    animation: none;
  }
}

/* 圆盘中心的数值与名称一起映到水面（随镜像倒置，被水波滤镜扰出涟漪） */
.reflect-text {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
  text-align: center;
  pointer-events: none;
}

/* 倒影里的灰色轨道淡化成同色系水光，让整圈倒影轮廓可见 */
.dial-reflect :deep(.el-progress-circle__track) {
  stroke: rgba(var(--dial-glow) / 0.22);
}

.glow-load { --dial-glow: 168 85 247; }
.glow-cpu { --dial-glow: 64 158 255; }
.glow-mem { --dial-glow: 103 194 58; }
.glow-disk { --dial-glow: 230 162 60; }

.stat-dial :deep(.el-progress-circle__path) {
  filter: drop-shadow(0 0 2px rgba(var(--dial-glow) / 0.9))
    drop-shadow(0 0 6px rgba(var(--dial-glow) / 0.7))
    drop-shadow(0 0 14px rgba(var(--dial-glow) / 0.45))
    drop-shadow(0 0 26px rgba(var(--dial-glow) / 0.25));
}

.dial-reflect :deep(.el-progress-circle__path) {
  filter: drop-shadow(0 0 3px rgba(var(--dial-glow) / 0.7))
    drop-shadow(0 0 10px rgba(var(--dial-glow) / 0.35));
}

.stat-dial :deep(.dial-value) {
  text-shadow: 0 0 12px rgba(var(--dial-glow) / 0.5);
}

/* 圆盘中心：数值 + 名称两行，塞进 Element Plus 的 __text 容器里 */
.stat-dial :deep(.el-progress__text) {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
}

.dial-value {
  font-size: 26px;
  font-weight: 700;
  line-height: 1.1;
  font-variant-numeric: tabular-nums;
}

.dial-label {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.cpu-color { color: #409eff; }
.mem-color { color: #67c23a; }
.disk-color { color: #e6a23c; }
.load-color { color: #a855f7; }

.stat-detail {
  position: relative;
  z-index: 2;
  margin-top: 12px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  line-height: 1.5;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  text-shadow: 0 0 6px rgba(0, 0, 0, 0.9), 0 0 2px rgba(0, 0, 0, 0.95);
}

.panel-card {
  margin-bottom: 20px;
  padding: 12px 0;
}

.disk-table-wrap {
  overflow-x: auto;
}

.disk-usage-cell {
  display: flex;
  align-items: center;
  gap: 10px;
}

.disk-usage-cell .el-progress {
  flex: 1;
  min-width: 80px;
}

.disk-usage-text {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  white-space: nowrap;
}

@media (max-width: 1200px) {
  .stat-grid {
    grid-template-columns: repeat(2, 1fr);
  }
}

@media (max-width: 768px) {
  .page-header {
    margin-bottom: 12px;
  }

  .stat-grid {
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }

  .dial-value {
    font-size: 21px;
  }

  .dial-label {
    font-size: 11px;
  }

  .stat-card {
    padding-bottom: 46px;
  }

  .stat-detail {
    margin-top: 6px;
    font-size: 11px;
  }

  .dial-reflect {
    top: calc(100% + 2px);
    height: 96px;
    margin: 0 auto;
    transform: perspective(150px) rotateX(-26deg);
  }

  .dial-reflect-inner {
    filter: url(#dialWaterRipple) blur(0.7px);
  }

  .panel-card {
    margin-bottom: 14px;
    padding: 8px 0;
  }

  .last-update {
    display: none;
  }

  .restart-fab {
    right: 12px;
    bottom: 12px;
  }
}

@media (max-width: 480px) {
  .stat-grid {
    grid-template-columns: 1fr 1fr;
    gap: 6px;
  }

  .page-header {
    gap: 4px;
  }

  .stat-card {
    padding: 8px 0 42px;
  }

  .dial-value {
    font-size: 18px;
  }

  .dial-label {
    font-size: 10px;
  }

  .stat-detail {
    font-size: 10px;
  }

  .panel-card {
    padding: 6px 0;
  }
}

.update-tag {
  margin-left: 8px;
}

.update-big-tip {
  margin-top: 12px;
}

.update-notes {
  margin-top: 16px;
}

.update-notes h4 {
  margin: 0 0 8px;
  font-size: 14px;
  font-weight: 500;
  color: var(--el-text-color-primary);
}

.update-notes-content {
  padding: 12px 16px;
  font-size: 13px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-word;
  background: var(--el-fill-color-lighter);
  border-radius: 4px;
  color: var(--el-text-color-primary);
}

.update-progress {
  margin-top: 16px;
}

.update-progress-text {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-top: 8px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.update-progress-pct {
  font-weight: 600;
  color: var(--el-text-color-primary);
  font-variant-numeric: tabular-nums;
}
</style>
