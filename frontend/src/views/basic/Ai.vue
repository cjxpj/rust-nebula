<script setup>
import { ref, computed, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

/* ================= 全局配置与模型列表 ================= */
const form = ref({
  open: false,
  // 当前选中模型 ID
  current_id: '',
  timeout: 120,
  inline_complete: true,
  // 全局默认审批模式：manual | auto | full，新建任务与新建智能体未指定时使用
  approval_mode: 'auto',
  // 全局默认自动继续：新建任务未单独设置时使用
  auto_continue: true,
  // 全局默认自动继续次数：0 表示不限制，新建任务未单独设置时使用
  auto_continue_max: 8,
  // 全局默认智能体 ID：新建任务与未指定智能体的任务使用；留空表示由服务端回退出厂默认智能体
  default_agent_id: '',
  // 模型列表：每项为独立完整配置
  models: [],
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)
// 正在测试连接的模型 ID
const testingId = ref('')
// 当前标签页：模型列表 / 智能体列表
const activeTab = ref('model')

// 当前选中模型
const currentModel = computed(
  () => form.value.models.find((m) => m.id === form.value.current_id) || null
)

/* ================= 服务商预设 =================
   常见 OpenAI 兼容服务商：选中后自动带出接口地址与常用模型；
   相关下拉均支持自由输入，便于对接其它服务商或自建服务 */
const aiProviders = [
  {
    name: 'DeepSeek',
    base_url: 'https://api.deepseek.com/v1',
    models: ['deepseek-flash', 'deepseek-v4-pro'],
    reasoning_models: ['deepseek-flash', 'deepseek-v4-pro'],
  },
  {
    name: 'OpenAI',
    base_url: 'https://api.openai.com/v1',
    models: ['gpt-6-astra', 'gpt-5.6-sol', 'gpt-5.6-terra', 'gpt-5.6-luna'],
    reasoning_models: ['gpt-6-astra', 'gpt-5.6-sol', 'gpt-5.6-terra'],
  },
  {
    name: '阿里云百炼（通义）',
    base_url: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
    models: ['qwen3.8-max', 'qwen3.8-flash', 'qwen3.7-max', 'qwen3.7-plus', 'qwen3.7-flash', 'qwen3-coder-next'],
    reasoning_models: ['qwen3.8-max', 'qwen3.8-flash', 'qwen3.7-max', 'qwen3.7-plus'],
  },
  {
    name: '月之暗面 Kimi',
    base_url: 'https://api.moonshot.cn/v1',
    models: ['kimi-k3', 'kimi-k2.7-code', 'kimi-k2.7-code-highspeed', 'kimi-k2.6'],
    reasoning_models: ['kimi-k3', 'kimi-k2.6'],
  },
  {
    name: '智谱 GLM',
    base_url: 'https://open.bigmodel.cn/api/paas/v4',
    models: [
      'glm-5.3',
      'glm-5.3-flash',
      'glm-5.2',
      'glm-5.1',
      'glm-5-turbo',
      // GLM-4 系列
      'glm-4.7-flash', // 免费
      'glm-4-flash-250414', // 免费
      'glm-4-flashx-250414',
      'glm-4-air-250414',
      'glm-4-airx',
      'glm-4-plus',
    ],
    reasoning_models: [
      'glm-5.3',
      'glm-5.3-flash',
      'glm-5.2',
      'glm-5.1',
      'glm-4.7-flash', // 免费，支持深度思考
      'glm-4-air-250414',
    ],
  },
  {
    name: '硅基流动 SiliconFlow',
    base_url: 'https://api.siliconflow.cn/v1',
    models: [
      'deepseek-ai/DeepSeek-V4-Pro',
      'deepseek-ai/DeepSeek-V4-Flash',
      'zai-org/GLM-5.3',
      'moonshotai/Kimi-K2.7-Code',
      'Qwen/Qwen3.5-397B-A17B',
    ],
    reasoning_models: ['deepseek-ai/DeepSeek-V4-Pro', 'deepseek-ai/DeepSeek-V4-Flash', 'zai-org/GLM-5.3'],
  },
  {
    name: 'Ollama 本地',
    base_url: 'http://localhost:11434/v1',
    models: ['qwen3.6', 'gemma4', 'qwen3', 'deepseek-r1'],
    reasoning_models: ['qwen3.6', 'gemma4', 'deepseek-r1'],
  },
]

// 未命中预设（自定义接口地址）时的通用示例模型，仍可直接输入其它模型名
const aiFallbackModels = ['deepseek-flash', 'gpt-5.6-sol', 'qwen3.8-max', 'kimi-k3', 'glm-5.3']
const aiFallbackReasoningModels = ['deepseek-flash', 'gpt-5.6-sol', 'qwen3.8-max', 'kimi-k3', 'glm-5.3']

/* ================= 模型长度（token） =================
   上下文输入长度与最大输出长度按 token 计，提供常用档位快捷选择，也可直接输入自定义数值；
   默认最佳值：上下文 512K、输出 16K（见 dto.DefaultAIContextLength / DefaultAIMaxTokens） */
const DEFAULT_CONTEXT_LENGTH = 512 * 1024
const DEFAULT_MAX_TOKENS = 16 * 1024

// 上下文输入长度快捷档位
const aiContextOptions = [
  { label: '128K（131072，通用）', value: 128 * 1024 },
  { label: '256K（262144，长上下文模型）', value: 256 * 1024 },
  { label: '512K（524288，默认最佳，推荐）', value: 512 * 1024 },
  { label: '1M（1048576，超长上下文）', value: 1024 * 1024 },
]

// 最大输出长度快捷档位
const aiMaxTokensOptions = [
  { label: '4K（4096，简短回复更快）', value: 4 * 1024 },
  { label: '16K（16384，均衡，推荐）', value: 16 * 1024 },
  { label: '32K（32768，长文输出）', value: 32 * 1024 },
  { label: '128K（131072，超长输出）', value: 128 * 1024 },
]

// token 数展示：131072 → 128K，1048576 → 1M，其余原样显示
function fmtTokens(n) {
  const v = Number(n) || 0
  if (v >= 1024 * 1024 && v % (1024 * 1024) === 0) return `${v / (1024 * 1024)}M`
  if (v >= 1024 && v % 1024 === 0) return `${v / 1024}K`
  return String(v)
}

/* 各模型的推荐长度 [上下文输入, 最大输出]（token）：
   长度上限由模型自身决定，故按模型逐一标注；选择模型后自动带出，仍可手动调整。
   未收录的模型（含自定义模型名）回退全局默认最佳值。数值为项目内推荐值，可对照服务商文档调整。 */
const aiModelLimits = {
  // DeepSeek
  'deepseek-flash': [128 * 1024, 8 * 1024],
  'deepseek-v4-pro': [256 * 1024, 32 * 1024],
  // OpenAI
  'gpt-6-astra': [1024 * 1024, 64 * 1024],
  'gpt-5.6-sol': [512 * 1024, 32 * 1024],
  'gpt-5.6-terra': [256 * 1024, 16 * 1024],
  'gpt-5.6-luna': [128 * 1024, 8 * 1024],
  // 阿里云百炼（通义）
  'qwen3.8-max': [1024 * 1024, 64 * 1024],
  'qwen3.8-flash': [128 * 1024, 8 * 1024],
  'qwen3.7-max': [512 * 1024, 32 * 1024],
  'qwen3.7-plus': [256 * 1024, 16 * 1024],
  'qwen3.7-flash': [128 * 1024, 8 * 1024],
  'qwen3-coder-next': [256 * 1024, 32 * 1024],
  // 月之暗面 Kimi
  'kimi-k3': [256 * 1024, 32 * 1024],
  'kimi-k2.7-code': [256 * 1024, 16 * 1024],
  'kimi-k2.7-code-highspeed': [256 * 1024, 16 * 1024],
  'kimi-k2.6': [128 * 1024, 16 * 1024],
  // 智谱 GLM
  'glm-5.3': [256 * 1024, 32 * 1024],
  'glm-5.3-flash': [128 * 1024, 16 * 1024],
  'glm-5.2': [256 * 1024, 16 * 1024],
  'glm-5.1': [128 * 1024, 16 * 1024],
  'glm-5-turbo': [128 * 1024, 8 * 1024],
  'glm-4.7-flash': [128 * 1024, 8 * 1024],
  'glm-4-flash-250414': [128 * 1024, 8 * 1024],
  'glm-4-flashx-250414': [128 * 1024, 8 * 1024],
  'glm-4-air-250414': [128 * 1024, 8 * 1024],
  'glm-4-airx': [128 * 1024, 8 * 1024],
  'glm-4-plus': [128 * 1024, 8 * 1024],
  // 硅基流动 SiliconFlow
  'deepseek-ai/DeepSeek-V4-Pro': [256 * 1024, 32 * 1024],
  'deepseek-ai/DeepSeek-V4-Flash': [128 * 1024, 8 * 1024],
  'zai-org/GLM-5.3': [256 * 1024, 32 * 1024],
  'moonshotai/Kimi-K2.7-Code': [256 * 1024, 16 * 1024],
  'Qwen/Qwen3.5-397B-A17B': [256 * 1024, 16 * 1024],
  // Ollama 本地
  'qwen3.6': [128 * 1024, 16 * 1024],
  'gemma4': [128 * 1024, 8 * 1024],
  'qwen3': [128 * 1024, 8 * 1024],
  'deepseek-r1': [128 * 1024, 16 * 1024],
}

// 取模型的推荐长度，未收录时回退全局默认最佳值
function modelLimits(model) {
  const hit = aiModelLimits[String(model || '').trim()]
  if (hit) return { context_length: hit[0], max_tokens: hit[1] }
  return { context_length: DEFAULT_CONTEXT_LENGTH, max_tokens: DEFAULT_MAX_TOKENS }
}

// 按当前模型带出其推荐长度（选择模型后自动调用，也可手动重置）
function applyModelLimits() {
  const l = modelLimits(dialogForm.value.model)
  dialogForm.value.context_length = l.context_length
  dialogForm.value.max_tokens = l.max_tokens
}

function normalizeBaseURL(u) {
  return String(u || '')
    .trim()
    .replace(/\/+$/, '')
    .toLowerCase()
}

// 按接口地址匹配预设服务商
function providerOf(baseUrl) {
  const cur = normalizeBaseURL(baseUrl)
  if (!cur) return null
  return aiProviders.find((p) => normalizeBaseURL(p.base_url) === cur) || null
}

// 生成模型项唯一标识（列表内不重复，用于选中与密钥保留匹配）
function uid() {
  return 'm' + Date.now().toString(36) + Math.random().toString(36).slice(2, 6)
}

/* ================= 加载 / 保存 ================= */
async function loadConfig(silent) {
  if (!silent) loading.value = true
  loadFailed.value = false
  try {
    const data = await apiPost({ type: 'get_ai_config' })
    form.value.open = Boolean(data.open)
    form.value.current_id = data.current_id || ''
    form.value.timeout = data.timeout || 120
    form.value.inline_complete = data.inline_complete !== undefined ? Boolean(data.inline_complete) : true
    form.value.approval_mode = data.approval_mode || 'auto'
    form.value.auto_continue = data.auto_continue !== undefined ? Boolean(data.auto_continue) : true
    form.value.auto_continue_max = Number(data.auto_continue_max) > 0 ? Math.floor(Number(data.auto_continue_max)) : 0
    form.value.default_agent_id = data.default_agent_id || ''
    const list = Array.isArray(data.models) ? data.models : []
    form.value.models = list.map((m) => ({
      id: m.id,
      name: m.name || '',
      base_url: m.base_url || '',
      // 密钥不回传，留空表示不修改
      api_key: '',
      api_key_set: Boolean(m.api_key_set),
      clear_api_key: false,
      model: m.model || '',
      vision: Boolean(m.vision),
      reasoning: Boolean(m.reasoning),
      reasoning_effort: m.reasoning_effort || '',
      reasoning_model: m.reasoning_model || '',
      context_length: Number(m.context_length) || DEFAULT_CONTEXT_LENGTH,
      max_tokens: Number(m.max_tokens) || DEFAULT_MAX_TOKENS,
      rate_limit: Number(m.rate_limit) || 0,
      concurrency: Math.max(1, Number(m.concurrency) || 1),
    }))
  } catch (e) {
    console.error('获取 AI 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 AI 配置失败')
  } finally {
    loading.value = false
  }
}

// 保存全部配置（模型列表 + 全局设置）；silent 为 true 时不弹出成功提示
async function persist(silent) {
  if (loadFailed.value) return false

  const cur = currentModel.value
  if (form.value.open && (!cur || !String(cur.base_url || '').trim())) {
    ElMessage.error('开启 AI 前请先添加并选中一个已填写接口地址的模型')
    return false
  }

  saving.value = true
  try {
    await apiPost({
      type: 'save_ai_config',
      data: {
        open: form.value.open,
        current_id: form.value.current_id,
        timeout: Number(form.value.timeout) || 120,
        inline_complete: form.value.inline_complete,
        approval_mode: form.value.approval_mode,
        auto_continue: Boolean(form.value.auto_continue),
        auto_continue_max: Number(form.value.auto_continue_max) > 0 ? Math.floor(Number(form.value.auto_continue_max)) : 0,
        default_agent_id: form.value.default_agent_id || '',
        models: form.value.models.map((m) => ({
          id: m.id,
          name: m.name || '',
          base_url: String(m.base_url || '').trim(),
          // 密钥留空表示保持服务端已保存的密钥不变
          api_key: String(m.api_key || '').trim(),
          clear_api_key: Boolean(m.clear_api_key),
          model: String(m.model || '').trim(),
          vision: Boolean(m.vision),
          reasoning: Boolean(m.reasoning),
          reasoning_effort: m.reasoning_effort || '',
          reasoning_model: String(m.reasoning_model || '').trim(),
          context_length: Math.floor(Number(m.context_length)) || DEFAULT_CONTEXT_LENGTH,
          max_tokens: Math.floor(Number(m.max_tokens)) || DEFAULT_MAX_TOKENS,
          rate_limit: Math.max(0, Math.floor(Number(m.rate_limit)) || 0),
          concurrency: Math.max(1, Math.floor(Number(m.concurrency)) || 1),
        })),
      },
    })
    // 重新拉取，获得服务端规范化后的 ID 与密钥状态
    await loadConfig(true)
    if (!silent) {
      ElMessage.success('AI 配置已保存')
    }
    return true
  } catch (e) {
    console.error('保存 AI 配置失败:', e)
    ElMessage.error(e?.message || '保存 AI 配置失败')
    return false
  } finally {
    saving.value = false
  }
}

/* ================= 列表操作 ================= */
// 选中模型即设为当前
async function setCurrent(m) {
  if (form.value.current_id === m.id) return
  const prev = form.value.current_id
  form.value.current_id = m.id
  if (!(await persist(true))) {
    form.value.current_id = prev
    return
  }
  ElMessage.success(`已切换当前模型：${m.name || m.model || '未命名模型'}`)
}

async function deleteModel(m) {
  try {
    await ElMessageBox.confirm(`确定删除模型「${m.name || m.model || '未命名模型'}」？`, '删除模型', {
      type: 'warning',
      confirmButtonText: '删除',
      cancelButtonText: '取消',
    })
  } catch {
    return
  }
  const i = form.value.models.findIndex((x) => x.id === m.id)
  if (i < 0) return
  form.value.models.splice(i, 1)
  if (form.value.current_id === m.id) {
    form.value.current_id = form.value.models[0]?.id || ''
  }
  if (await persist(true)) {
    ElMessage.success('模型已删除')
  }
}

// 测试连接：以该模型为当前模型发起一次对话
async function testModel(m) {
  if (loadFailed.value) return
  if (!form.value.open) {
    ElMessage.warning('请先开启 AI')
    return
  }
  if (!String(m.base_url || '').trim()) {
    ElMessage.error('该模型未填写接口地址')
    return
  }
  const prev = form.value.current_id
  form.value.current_id = m.id
  // 测试前先保存，保证服务端使用该模型配置
  if (!(await persist(true))) {
    form.value.current_id = prev
    return
  }

  testingId.value = m.id
  try {
    // 模型响应可能较慢，按配置的请求超时（秒）并留出余量，避免误报连接失败
    const timeout = (Number(form.value.timeout) || 120) * 1000 + 10000
    const res = await apiPost(
      {
        type: 'ai_chat',
        data: { messages: [{ role: 'user', content: '请只回复：连接成功' }] },
      },
      { noRetry: true, timeout }
    )
    if (res.status === 'error') {
      throw new Error(res.error || '连接失败')
    }
    ElMessage.success(`连接成功，模型回复：${(res.content || '').slice(0, 50)}`)
  } catch (e) {
    console.error('AI 连接测试失败:', e)
    ElMessage.error(e?.message || '连接失败')
  } finally {
    testingId.value = ''
  }
}

function onToggleOpen() {
  if (loadFailed.value) return
  persist(true)
}

function onToggleComplete() {
  if (loadFailed.value) return
  persist(true)
}

function onTimeoutChange() {
  if (loadFailed.value) return
  persist(true)
}

function onApprovalModeChange() {
  if (loadFailed.value) return
  persist(true)
}

function onAutoContinueChange() {
  if (loadFailed.value) return
  persist(true)
}

function onAutoContinueMaxChange() {
  if (loadFailed.value) return
  persist(true)
}

/* ================= 添加 / 编辑弹窗 ================= */
const dialogVisible = ref(false)
const dialogEditing = ref(false)
const dialogProvider = ref('')
const dialogForm = ref(newDialogForm())

function newDialogForm() {
  return {
    id: '',
    name: '',
    base_url: '',
    api_key: '',
    api_key_set: false,
    clear_api_key: false,
    model: '',
    vision: false,
    reasoning: false,
    reasoning_effort: '',
    reasoning_model: '',
    // 长度限制默认填入最佳值
    context_length: DEFAULT_CONTEXT_LENGTH,
    max_tokens: DEFAULT_MAX_TOKENS,
    // 频率限制：0 表示不限制；并发限制：默认 1，即同一模型串行请求
    rate_limit: 0,
    concurrency: 1,
  }
}

// 弹窗内模型候选：跟随所选预设服务商
const dialogCurrentProvider = computed(
  () => aiProviders.find((p) => p.name === dialogProvider.value) || null
)
const dialogModelOptions = computed(() =>
  dialogCurrentProvider.value ? dialogCurrentProvider.value.models : aiFallbackModels
)
// 模型名输入框的候选建议：既能下拉选预设，也能直接编辑任意模型名
function dialogModelSuggestions(queryString, cb) {
  const q = String(queryString || '').trim().toLowerCase()
  const list = q
    ? dialogModelOptions.value.filter((m) => String(m).toLowerCase().includes(q))
    : dialogModelOptions.value
  cb(list.map((m) => ({ value: m })))
}
const dialogReasoningModelOptions = computed(() =>
  dialogCurrentProvider.value ? dialogCurrentProvider.value.reasoning_models : aiFallbackReasoningModels
)
// 当前模型推荐的上下文 / 输出长度文案（用于提示与重置按钮）
const dialogModelLimitText = computed(() => {
  const l = modelLimits(dialogForm.value.model)
  return `${fmtTokens(l.context_length)} / ${fmtTokens(l.max_tokens)}`
})

// 选择预设服务商：带出接口地址与默认模型
function onDialogProviderChange(name) {
  const p = aiProviders.find((x) => x.name === name)
  if (!p) return
  dialogForm.value.base_url = p.base_url
  const before = String(dialogForm.value.model || '').trim()
  if (!p.models.includes(before)) {
    dialogForm.value.model = p.models[0] || ''
  }
  // 模型发生变化时，按该模型自身的推荐长度带出上下文/输出长度
  if (String(dialogForm.value.model || '').trim() !== before) applyModelLimits()
  const rm = String(dialogForm.value.reasoning_model || '').trim()
  if (rm && !p.reasoning_models.includes(rm) && !p.models.includes(rm)) {
    dialogForm.value.reasoning_model = ''
  }
  if (!String(dialogForm.value.name || '').trim()) {
    dialogForm.value.name = p.name
  }
}

// 手动填写接口地址：同步预设选中状态并补齐默认值
function onDialogBaseUrlChange() {
  const p = providerOf(dialogForm.value.base_url)
  dialogProvider.value = p ? p.name : ''
  if (!p) return
  if (!String(dialogForm.value.model || '').trim()) {
    dialogForm.value.model = p.models[0] || ''
  }
  if (!String(dialogForm.value.name || '').trim()) {
    dialogForm.value.name = p.name
  }
}

function markClearKey() {
  dialogForm.value.api_key = ''
  dialogForm.value.clear_api_key = true
  dialogForm.value.api_key_set = false
}

function openAddDialog() {
  dialogEditing.value = false
  dialogProvider.value = ''
  dialogForm.value = newDialogForm()
  dialogVisible.value = true
}

function openEditDialog(m) {
  dialogEditing.value = true
  const p = providerOf(m.base_url)
  dialogProvider.value = p ? p.name : ''
  dialogForm.value = {
    id: m.id,
    name: m.name || '',
    base_url: m.base_url || '',
    api_key: '',
    api_key_set: Boolean(m.api_key_set),
    clear_api_key: false,
    model: m.model || '',
    vision: Boolean(m.vision),
    reasoning: Boolean(m.reasoning),
    reasoning_effort: m.reasoning_effort || '',
    reasoning_model: m.reasoning_model || '',
    context_length: Number(m.context_length) || DEFAULT_CONTEXT_LENGTH,
    max_tokens: Number(m.max_tokens) || DEFAULT_MAX_TOKENS,
    rate_limit: Number(m.rate_limit) || 0,
    concurrency: Math.max(1, Number(m.concurrency) || 1),
  }
  dialogVisible.value = true
}

async function onDialogConfirm() {
  const f = dialogForm.value
  const baseUrl = String(f.base_url || '').trim()
  if (!baseUrl) {
    ElMessage.error('请填写接口地址')
    return
  }
  // 模型名允许留空：留空时由服务端使用默认模型
  const model = String(f.model || '').trim()
  // 长度限制：非法值回退默认最佳值，输出长度不超过上下文长度（与后端归一化保持一致）
  const contextLength = Math.floor(Number(f.context_length)) || DEFAULT_CONTEXT_LENGTH
  let maxTokens = Math.floor(Number(f.max_tokens)) || DEFAULT_MAX_TOKENS
  if (maxTokens > contextLength) maxTokens = contextLength
  f.context_length = contextLength
  f.max_tokens = maxTokens
  // 频率限制：非法值统一按「不限制」（0）处理；并发限制：最低 1，与后端归一化保持一致
  f.rate_limit = Math.max(0, Math.floor(Number(f.rate_limit)) || 0)
  f.concurrency = Math.max(1, Math.floor(Number(f.concurrency)) || 1)
  const item = {
    id: f.id || uid(),
    name: String(f.name || '').trim() || model,
    base_url: baseUrl,
    api_key: String(f.api_key || '').trim(),
    api_key_set: f.api_key_set,
    clear_api_key: f.clear_api_key,
    model,
    vision: f.vision,
    reasoning: f.reasoning,
    reasoning_effort: f.reasoning_effort || '',
    reasoning_model: String(f.reasoning_model || '').trim(),
    context_length: contextLength,
    max_tokens: maxTokens,
    rate_limit: f.rate_limit,
    concurrency: f.concurrency,
  }

  if (dialogEditing.value) {
    const i = form.value.models.findIndex((x) => x.id === f.id)
    if (i >= 0) form.value.models.splice(i, 1, item)
  } else {
    form.value.models.push(item)
    // 首个模型自动设为当前
    if (!form.value.current_id) form.value.current_id = item.id
  }

  if (!(await persist(true))) {
    await loadConfig(true)
    return
  }
  ElMessage.success(dialogEditing.value ? '模型已更新' : '模型已添加')
  dialogVisible.value = false
}

/* ================= 智能体列表 =================
   智能体是可复用的任务预设：名称 + 系统提示 + 工作提示词 + 可用内置技能 + 模型 + 上下文策略 + 推理设置。
   各任务在「词库调试」中自行选用智能体，同一个智能体可被多个任务共用；选用后只把该套预设套到任务上，
   任务的对话与记忆保持不变。名字带 builtin 前缀的是应用内置智能体（随程序出厂），只可编辑、不可删除 */
const agents = ref([])
const agentsLoading = ref(false)
const agentDialogVisible = ref(false)
const agentDialogEditing = ref(false)
const agentDialogForm = ref(newAgentForm())

function newAgentForm() {
  return {
    id: '',
    name: '',
    system: '',
    prompt: '',
    skills: [],
    model: '',
    context_mode: 'auto',
    reasoning_mode: 'inherit',
    reasoning_effort: '',
    reasoning_model: '',
  }
}

// 智能体模型候选：取全局模型列表中的模型名
const agentModelOptions = computed(() => {
  const list = []
  for (const m of form.value.models) {
    const v = String(m.model || '').trim()
    if (v && !list.includes(v)) list.push(v)
  }
  return list
})

const AGENT_CONTEXT_LABEL = { auto: '按需附带', always: '每轮附带', never: '从不附带' }

function agentContextLabel(v) {
  return AGENT_CONTEXT_LABEL[v] || '按需附带'
}

async function loadAgents() {
  agentsLoading.value = true
  try {
    const data = await apiPost({ type: 'list_ai_agents', data: {} }, { noRetry: true })
    agents.value = (data && data.list) || []
  } catch (e) {
    console.error('获取智能体列表失败:', e)
    agents.value = []
  } finally {
    agentsLoading.value = false
  }
}

// 点击智能体卡片即设为默认智能体：与「模型列表」点击设为当前模型一致
async function setDefaultAgent(a) {
  if (form.value.default_agent_id === a.id) return
  const prev = form.value.default_agent_id
  form.value.default_agent_id = a.id
  if (!(await persist(true))) {
    form.value.default_agent_id = prev
    return
  }
  ElMessage.success(`已设为默认智能体：${a.name || '未命名智能体'}`)
}

function openAddAgentDialog() {
  agentDialogEditing.value = false
  agentDialogForm.value = newAgentForm()
  agentDialogVisible.value = true
}

function openEditAgentDialog(a) {
  agentDialogEditing.value = true
  agentDialogForm.value = {
    id: a.id,
    name: a.name || '',
    system: a.system || '',
    prompt: a.prompt || '',
    skills: [...(a.skills || [])],
    model: a.model || '',
    context_mode: a.context_mode || 'auto',
    reasoning_mode: a.reasoning_mode || 'inherit',
    reasoning_effort: a.reasoning_effort || '',
    reasoning_model: a.reasoning_model || '',
  }
  agentDialogVisible.value = true
}

async function onAgentDialogConfirm() {
  const f = agentDialogForm.value
  const name = String(f.name || '').trim()
  if (!name) {
    ElMessage.error('请填写智能体名称')
    return
  }
  saving.value = true
  try {
    await apiPost({
      type: 'save_ai_agent',
      data: {
        id: f.id || '',
        name,
        system: f.system || '',
        prompt: f.prompt || '',
        skills: f.skills || [],
        model: String(f.model || '').trim(),
        context_mode: f.context_mode,
        reasoning_mode: f.reasoning_mode,
        reasoning_effort: f.reasoning_effort || '',
        reasoning_model: String(f.reasoning_model || '').trim(),
      },
    })
    await loadAgents()
    ElMessage.success(agentDialogEditing.value ? '智能体已更新' : '智能体已添加')
    agentDialogVisible.value = false
  } catch (e) {
    console.error('保存智能体失败:', e)
    ElMessage.error(e?.message || '保存智能体失败')
  } finally {
    saving.value = false
  }
}

async function deleteAgent(a) {
  try {
    await ElMessageBox.confirm(
      `确定删除智能体「${a.name || '未命名智能体'}」？已选用它的任务会退回默认智能体，对话与记忆不受影响。`,
      '删除智能体',
      { type: 'warning', confirmButtonText: '删除', cancelButtonText: '取消' }
    )
  } catch {
    return
  }
  try {
    const data = await apiPost({ type: 'delete_ai_agent', data: { id: a.id } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '删除智能体失败')
    // 被删的正是默认智能体：清空默认，由服务端回退出厂默认智能体
    if (form.value.default_agent_id === a.id) {
      form.value.default_agent_id = ''
      await persist(true)
    }
    await loadAgents()
    ElMessage.success('智能体已删除')
  } catch (e) {
    ElMessage.error(e?.message || '删除智能体失败')
  }
}

/* ================= 项目记忆 =================
   全局一份，所有任务共享：随每轮对话注入系统提示，供 AI 持续参考（项目背景、约定、常用路径等） */
const memoryDialogVisible = ref(false)
const memoryDialogText = ref('')
const memoryHasContent = ref(false)

const memorySummary = computed(() => (memoryHasContent.value ? '已设置' : '未设置'))

async function loadMemory() {
  try {
    const data = await apiPost({ type: 'get_ai_memory', data: {} }, { noRetry: true })
    memoryHasContent.value = Boolean(String((data && data.content) || '').trim())
  } catch (e) {
    console.error('获取项目记忆失败:', e)
  }
}

function openMemoryDialog() {
  memoryDialogVisible.value = true
  memoryDialogText.value = ''
  // 记忆可能较长，打开时单独拉取最新内容，避免与配置保存流程耦合
  apiPost({ type: 'get_ai_memory', data: {} }, { noRetry: true })
    .then((data) => {
      memoryDialogText.value = (data && data.content) || ''
    })
    .catch((e) => {
      console.error('获取项目记忆失败:', e)
    })
}

async function saveMemoryDialog() {
  saving.value = true
  try {
    await apiPost({ type: 'save_ai_memory', data: { content: memoryDialogText.value || '' } })
    memoryHasContent.value = Boolean(String(memoryDialogText.value || '').trim())
    ElMessage.success('项目记忆已保存')
    memoryDialogVisible.value = false
  } catch (e) {
    console.error('保存项目记忆失败:', e)
    ElMessage.error(e?.message || '保存项目记忆失败')
  } finally {
    saving.value = false
  }
}

/* ================= 技能列表 =================
   技能 = 名称 + 描述 + 正文；系统提示只注入名称与描述，
   模型判断任务与某技能描述相符时，再按需调用 read_skill 读取该技能正文。
   内置技能（builtin=true，如「词库工具能力」「词库语法结构」）随程序分发，只读 */
const skills = ref([])
const skillsLoading = ref(false)
const skillDialogVisible = ref(false)
const skillDialogEditing = ref(false)
// 查看态：内置技能只读展示，禁用保存
const skillDialogReadonly = ref(false)
const skillDialogForm = ref(newSkillForm())

function newSkillForm() {
  return { id: '', name: '', description: '', content: '' }
}

async function loadSkills() {
  skillsLoading.value = true
  try {
    const data = await apiPost({ type: 'list_ai_skills', data: {} }, { noRetry: true })
    skills.value = (data && data.list) || []
  } catch (e) {
    console.error('获取技能列表失败:', e)
    skills.value = []
  } finally {
    skillsLoading.value = false
  }
}

function openAddSkillDialog() {
  skillDialogEditing.value = false
  skillDialogReadonly.value = false
  skillDialogForm.value = newSkillForm()
  skillDialogVisible.value = true
}

function openEditSkillDialog(s) {
  skillDialogEditing.value = true
  skillDialogReadonly.value = false
  skillDialogForm.value = {
    id: s.id,
    name: s.name || '',
    description: s.description || '',
    content: s.content || '',
  }
  skillDialogVisible.value = true
}

// 查看内置技能正文（只读，不可编辑保存）
function openViewSkillDialog(s) {
  skillDialogEditing.value = false
  skillDialogReadonly.value = true
  skillDialogForm.value = {
    id: s.id,
    name: s.name || '',
    description: s.description || '',
    content: s.content || '',
  }
  skillDialogVisible.value = true
}

async function onSkillDialogConfirm() {
  const f = skillDialogForm.value
  const name = String(f.name || '').trim()
  if (!name) {
    ElMessage.error('请填写技能名称')
    return
  }
  saving.value = true
  try {
    await apiPost({
      type: 'save_ai_skill',
      data: {
        id: f.id || '',
        name,
        description: String(f.description || '').trim(),
        content: f.content || '',
      },
    })
    await loadSkills()
    ElMessage.success(skillDialogEditing.value ? '技能已更新' : '技能已添加')
    skillDialogVisible.value = false
  } catch (e) {
    console.error('保存技能失败:', e)
    ElMessage.error(e?.message || '保存技能失败')
  } finally {
    saving.value = false
  }
}

async function deleteSkill(s) {
  try {
    await ElMessageBox.confirm(`确定删除技能「${s.name || '未命名技能'}」？`, '删除技能', {
      type: 'warning',
      confirmButtonText: '删除',
      cancelButtonText: '取消',
    })
  } catch {
    return
  }
  try {
    await apiPost({ type: 'delete_ai_skill', data: { id: s.id } }, { noRetry: true })
    await loadSkills()
    ElMessage.success('技能已删除')
  } catch (e) {
    ElMessage.error(e?.message || '删除技能失败')
  }
}

/* ================= 可勾选的内置技能 =================
   智能体只声明内置技能；技能列表中的自建技能始终全部可用，无需在智能体里声明 */
const builtinSkillOptions = computed(() => skills.value.filter((s) => s.builtin))

onMounted(() => {
  loadConfig()
  loadAgents()
  loadMemory()
  loadSkills()
})
</script>

<template>
  <div class="page">
    <div class="global-bar">
      <div class="global-item">
        <span class="global-label">启用 AI</span>
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
          @change="onToggleOpen"
        />
      </div>
      <div class="global-item">
        <span class="global-label">代码补全</span>
        <ElSwitch
          v-model="form.inline_complete"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
          @change="onToggleComplete"
        />
      </div>
      <div class="global-item">
        <span class="global-label">超时时间</span>
        <ElInputNumber
          v-model="form.timeout"
          :min="5"
          :max="600"
          :disabled="loadFailed"
          controls-position="right"
          :style="isMobile ? 'width: 100%' : 'width: 120px'"
          @change="onTimeoutChange"
        />
        <span class="global-hint">秒</span>
      </div>
      <div class="global-item">
        <span class="global-label">默认审批</span>
        <ElSelect
          v-model="form.approval_mode"
          :disabled="loadFailed"
          :style="isMobile ? 'width: 100%' : 'width: 280px'"
          @change="onApprovalModeChange"
        >
          <ElOption label="手动审批（每次调用都确认）" value="manual" />
          <ElOption label="自动审批（项目内读写与运行放行，删除/移动需确认）" value="auto" />
          <ElOption label="完全访问（全部自动执行）" value="full" />
        </ElSelect>
        <span class="global-hint">新建任务默认使用</span>
      </div>
      <div class="global-item">
        <span class="global-label">自动继续</span>
        <ElSwitch
          v-model="form.auto_continue"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
          @change="onAutoContinueChange"
        />
        <span class="global-hint">AI 因轮数/时间上限收尾时自动发送「继续」，新建任务默认使用</span>
      </div>
      <div class="global-item">
        <span class="global-label">自动继续次数</span>
        <ElInputNumber
          v-model="form.auto_continue_max"
          :min="0"
          :max="999"
          :disabled="loadFailed || !form.auto_continue"
          controls-position="right"
          :style="isMobile ? 'width: 100%' : 'width: 120px'"
          @change="onAutoContinueMaxChange"
        />
        <span class="global-hint">次，0 表示不限制；新建任务默认使用</span>
      </div>
      <div class="global-item">
        <span class="global-label">项目记忆</span>
        <ElButton size="small" :disabled="loadFailed" @click="openMemoryDialog">编辑记忆</ElButton>
        <span class="global-hint">{{ memorySummary }}</span>
      </div>
    </div>

    <ElTabs v-model="activeTab" class="ai-tabs">
      <ElTabPane name="model">
        <template #label>
          <span class="tab-label">模型列表<em v-if="form.models.length" class="tab-count">{{ form.models.length }}</em></span>
        </template>
        <div class="section-head">
          <ElButton type="primary" :disabled="loadFailed" @click="openAddDialog">添加模型</ElButton>
        </div>

        <div v-loading="loading" class="model-list">
          <ElEmpty v-if="!form.models.length" description="暂无模型，点击右上角「添加模型」" />
          <div
            v-for="m in form.models"
            :key="m.id"
            class="model-card"
            :class="{ 'is-current': m.id === form.current_id }"
            @click="setCurrent(m)"
          >
            <div class="card-main">
              <div class="card-title-row">
                <span class="card-name">{{ m.name || m.model || '未命名模型' }}</span>
                <ElTag v-if="m.id === form.current_id" type="success" size="small" effect="dark">当前</ElTag>
                <ElTag v-if="m.vision" type="info" size="small">视觉</ElTag>
                <ElTag v-if="m.reasoning" type="warning" size="small">思考模式</ElTag>
              </div>
              <div class="card-meta">
                <span class="meta-item">模型：{{ m.model || '未填写' }}</span>
                <span class="meta-item">地址：{{ m.base_url || '未填写' }}</span>
                <span class="meta-item">密钥：{{ m.api_key_set ? '已配置' : '未配置' }}</span>
                <span class="meta-item">
                  长度：输入 {{ fmtTokens(m.context_length) }} / 输出 {{ fmtTokens(m.max_tokens) }}
                </span>
                <span v-if="m.reasoning_model" class="meta-item">推理模型：{{ m.reasoning_model }}</span>
                <span class="meta-item">
                  限制：频率 {{ m.rate_limit > 0 ? `${m.rate_limit} 次/分` : '不限' }} / 并发 {{ m.concurrency || 1 }} 路
                </span>
              </div>
            </div>
            <div class="card-actions" @click.stop>
              <ElButton size="small" :loading="testingId === m.id" @click="testModel(m)">测试</ElButton>
              <ElButton size="small" @click="openEditDialog(m)">编辑</ElButton>
              <ElButton size="small" type="danger" plain @click="deleteModel(m)">删除</ElButton>
            </div>
          </div>
        </div>
      </ElTabPane>

      <ElTabPane name="agent">
        <template #label>
          <span class="tab-label">智能体列表<em v-if="agents.length" class="tab-count">{{ agents.length }}</em></span>
        </template>
        <div class="section-head">
          <ElButton type="primary" :disabled="loadFailed" @click="openAddAgentDialog">添加智能体</ElButton>
        </div>

        <div v-loading="agentsLoading" class="model-list">
          <ElEmpty v-if="!agents.length" description="暂无智能体，点击右上角「添加智能体」" />
          <div
            v-for="a in agents"
            :key="a.id"
            class="model-card agent-card selectable"
            :class="{ 'is-current': a.id === form.default_agent_id }"
            @click="setDefaultAgent(a)"
          >
            <div class="card-main">
              <div class="card-title-row">
                <span class="card-name">{{ a.name || '未命名智能体' }}</span>
                <ElTag v-if="a.id === form.default_agent_id" type="success" size="small" effect="dark">默认</ElTag>
                <ElTag v-if="a.builtin" type="info" size="small">内置</ElTag>
              </div>
              <div class="card-meta">
                <span class="meta-item">模型：{{ a.model || '全局默认' }}</span>
                <span class="meta-item">上下文：{{ agentContextLabel(a.context_mode) }}</span>
                <span class="meta-item">
                  思考：{{ a.reasoning_mode === 'on' ? '开启' : a.reasoning_mode === 'off' ? '关闭' : '跟随全局' }}
                </span>
                <span class="meta-item">系统提示：{{ a.system ? '已自定义' : '未设置（用内置词库开发提示词）' }}</span>
                <span class="meta-item">工作提示词：{{ a.prompt ? '已设置' : '未设置' }}</span>
                <span class="meta-item">可用技能：{{ (a.skills || []).length ? (a.skills || []).join('、') : '仅自建技能' }}</span>
              </div>
            </div>
            <div class="card-actions" @click.stop>
              <ElButton size="small" @click="openEditAgentDialog(a)">编辑</ElButton>
              <ElButton v-if="!a.builtin" size="small" type="danger" plain @click="deleteAgent(a)">删除</ElButton>
              <span v-if="a.builtin" class="builtin-tip">随程序分发，不可删除</span>
            </div>
          </div>
        </div>
      </ElTabPane>

      <ElTabPane name="skill">
        <template #label>
          <span class="tab-label">技能列表<em v-if="skills.length" class="tab-count">{{ skills.length }}</em></span>
        </template>
        <div class="section-head">
          <ElButton type="primary" :disabled="loadFailed" @click="openAddSkillDialog">添加技能</ElButton>
        </div>

        <div v-loading="skillsLoading" class="model-list">
          <ElEmpty v-if="!skills.length" description="暂无技能，点击右上角「添加技能」" />
          <div v-for="s in skills" :key="s.id" class="model-card agent-card">
            <div class="card-main">
              <div class="card-title-row">
                <span class="card-name">{{ s.name || '未命名技能' }}</span>
                <ElTag v-if="s.builtin" type="info" size="small">内置</ElTag>
              </div>
              <div class="card-desc">
                {{ s.description || '（未填写描述，AI 可能不会主动读取该技能）' }}
              </div>
              <div class="card-meta">
                <span class="meta-item">正文：{{ (s.content || '').length }} 字</span>
              </div>
            </div>
            <div class="card-actions">
              <ElButton v-if="!s.builtin" size="small" @click="openEditSkillDialog(s)">编辑</ElButton>
              <ElButton v-if="!s.builtin" size="small" type="danger" plain @click="deleteSkill(s)">删除</ElButton>
              <ElButton v-if="s.builtin" size="small" @click="openViewSkillDialog(s)">查看</ElButton>
              <span v-if="s.builtin" class="builtin-tip">随程序分发，不可修改</span>
            </div>
          </div>
        </div>
      </ElTabPane>
    </ElTabs>

    <ElDialog
      v-model="dialogVisible"
      :title="dialogEditing ? '编辑模型' : '添加模型'"
      :width="isMobile ? '92%' : '560px'"
      :close-on-click-modal="false"
      append-to-body
    >
      <ElForm :model="dialogForm" label-position="top">
        <ElFormItem label="服务商预设">
          <ElSelect
            v-model="dialogProvider"
            clearable
            placeholder="选择预设可自动填入接口地址与常用模型"
            style="width: 100%"
            @change="onDialogProviderChange"
          >
            <ElOption v-for="p in aiProviders" :key="p.name" :label="p.name" :value="p.name" />
          </ElSelect>
          <div class="form-hint">不选择预设时，直接填写下方接口地址与模型名即为自定义</div>
        </ElFormItem>

        <ElFormItem label="名称">
          <ElInput v-model="dialogForm.name" placeholder="列表展示名称，如 DeepSeek" />
        </ElFormItem>

        <ElFormItem label="接口地址">
          <ElInput
            v-model="dialogForm.base_url"
            placeholder="https://api.deepseek.com/v1"
            @change="onDialogBaseUrlChange"
          />
        </ElFormItem>

        <ElFormItem label="密钥">
          <ElInput
            v-model="dialogForm.api_key"
            show-password
            :placeholder="dialogForm.api_key_set ? '已保存（留空则不修改）' : 'sk-...（本地服务可留空）'"
          />
          <div v-if="dialogForm.api_key_set" class="form-hint">
            已保存密钥
            <ElButton link size="small" type="primary" @click="markClearKey">清除已保存密钥</ElButton>
          </div>
        </ElFormItem>

        <ElFormItem label="模型">
          <ElAutocomplete
            v-model="dialogForm.model"
            :fetch-suggestions="dialogModelSuggestions"
            clearable
            placeholder="选择或输入模型名"
            style="width: 100%"
            @change="applyModelLimits"
          />
          <div class="form-hint">
            留空则使用服务商默认模型，适用于地址已内置默认模型的本地服务；选择模型后自动带出该模型的推荐长度
          </div>
        </ElFormItem>

        <ElFormItem label="上下文输入长度">
          <ElSelect
            v-model="dialogForm.context_length"
            filterable
            allow-create
            default-first-option
            placeholder="选择档位或输入自定义 token 数"
            style="width: 100%"
          >
            <ElOption
              v-for="o in aiContextOptions"
              :key="o.value"
              :label="o.label"
              :value="o.value"
            />
          </ElSelect>
          <div class="form-hint">
            模型单次可接收的最大输入量（token），该模型推荐 {{ fmtTokens(modelLimits(dialogForm.model).context_length) }}，
            当前 {{ fmtTokens(dialogForm.context_length) }}
          </div>
        </ElFormItem>

        <ElFormItem label="最大输出长度">
          <ElSelect
            v-model="dialogForm.max_tokens"
            filterable
            allow-create
            default-first-option
            placeholder="选择档位或输入自定义 token 数"
            style="width: 100%"
          >
            <ElOption
              v-for="o in aiMaxTokensOptions"
              :key="o.value"
              :label="o.label"
              :value="o.value"
            />
          </ElSelect>
          <div class="form-hint">
            单次回复的最大长度（token），该模型推荐 {{ fmtTokens(modelLimits(dialogForm.model).max_tokens) }}，
            当前 {{ fmtTokens(dialogForm.max_tokens) }}；
            <ElButton link size="small" type="primary" @click="applyModelLimits">
              重置为该模型推荐值（{{ dialogModelLimitText }}）
            </ElButton>
          </div>
        </ElFormItem>

        <ElFormItem label="请求频率上限">
          <ElInputNumber v-model="dialogForm.rate_limit" :min="0" :step="10" :precision="0" style="width: 100%" />
          <div class="form-hint">
            每分钟最多发起的请求数（该模型独立生效），超出后自动排队等待；0 表示不限制
          </div>
        </ElFormItem>

        <ElFormItem label="并发上限">
          <ElInputNumber v-model="dialogForm.concurrency" :min="1" :step="1" :precision="0" style="width: 100%" />
          <div class="form-hint">
            同一时刻最多进行中的请求数（该模型独立生效），默认 1 即串行请求，超出后自动排队等待；
            仅在该模型支持并行时上调
          </div>
        </ElFormItem>

        <ElFormItem label="视觉能力">
          <ElSwitch v-model="dialogForm.vision" inline-prompt active-text="开启" inactive-text="关闭" />
          <div class="form-hint">开启后词库运行输出中的图片会上传给该模型查看（需该模型支持多模态输入）</div>
        </ElFormItem>

        <ElFormItem label="思考模式">
          <ElSwitch v-model="dialogForm.reasoning" inline-prompt active-text="开启" inactive-text="关闭" />
          <div class="form-hint">开启后 AI 先推理再回答，支持的服务商会返回思维链（任务可单独覆盖）</div>
        </ElFormItem>

        <ElFormItem label="推理强度">
          <ElSelect v-model="dialogForm.reasoning_effort" style="width: 100%">
            <ElOption label="默认（不指定，由模型决定）" value="" />
            <ElOption label="低（更快，适合简单任务）" value="low" />
            <ElOption label="中（平衡，推荐）" value="medium" />
            <ElOption label="高（更充分，适合复杂任务）" value="high" />
            <ElOption label="最高（max，DeepSeek / Kimi 专属档）" value="max" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="推理模型">
          <ElSelect
            v-model="dialogForm.reasoning_model"
            filterable
            allow-create
            clearable
            default-first-option
            placeholder="留空则沿用上方模型"
            style="width: 100%"
          >
            <ElOption v-for="m in dialogReasoningModelOptions" :key="m" :label="m" :value="m" />
          </ElSelect>
          <div class="form-hint">开启思考模式时改用该模型，适合「普通模型 + 推理模型」分开配置的服务商</div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="dialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="saving" @click="onDialogConfirm">确定</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="agentDialogVisible"
      :title="agentDialogEditing ? '编辑智能体' : '添加智能体'"
      :width="isMobile ? '92%' : '640px'"
      :close-on-click-modal="false"
      append-to-body
    >
      <ElForm :model="agentDialogForm" label-position="top">
        <ElFormItem label="名称">
          <ElInput v-model="agentDialogForm.name" placeholder="智能体名称，如「网页词库」" />
        </ElFormItem>

        <ElFormItem label="系统提示">
          <ElInput
            v-model="agentDialogForm.system"
            type="textarea"
            :rows="6"
            resize="vertical"
            placeholder="该智能体的角色设定与工作约定，留空则使用内置词库开发提示词"
          />
          <div class="form-hint">留空时选用它的任务使用内置词库开发提示词</div>
        </ElFormItem>

        <ElFormItem label="工作提示词">
          <ElInput
            v-model="agentDialogForm.prompt"
            type="textarea"
            :rows="8"
            resize="vertical"
            placeholder="本智能体负责的词库场景与工作方式，如：先读取哪个技能、菜单与触发词怎么写、有哪些硬性要求"
          />
          <div class="form-hint">随系统提示注入，任务选用该智能体时生效；留空则不注入</div>
        </ElFormItem>

        <ElFormItem label="模型">
          <ElSelect
            v-model="agentDialogForm.model"
            filterable
            allow-create
            clearable
            default-first-option
            placeholder="留空则使用全局默认模型"
            style="width: 100%"
          >
            <ElOption v-for="m in agentModelOptions" :key="m" :label="m" :value="m" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="上下文策略">
          <ElSelect v-model="agentDialogForm.context_mode" style="width: 100%">
            <ElOption label="按需附带（推荐）" value="auto" />
            <ElOption label="每轮附带当前词库" value="always" />
            <ElOption label="从不附带" value="never" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="思考模式">
          <ElSelect v-model="agentDialogForm.reasoning_mode" style="width: 100%">
            <ElOption label="跟随全局" value="inherit" />
            <ElOption label="开启" value="on" />
            <ElOption label="关闭" value="off" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="推理强度">
          <ElSelect v-model="agentDialogForm.reasoning_effort" style="width: 100%">
            <ElOption label="默认（不指定，由模型决定）" value="" />
            <ElOption label="低（更快，适合简单任务）" value="low" />
            <ElOption label="中（平衡，推荐）" value="medium" />
            <ElOption label="高（更充分，适合复杂任务）" value="high" />
            <ElOption label="最高（max，DeepSeek / Kimi 专属档）" value="max" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="推理模型">
          <ElSelect
            v-model="agentDialogForm.reasoning_model"
            filterable
            allow-create
            clearable
            default-first-option
            placeholder="留空则沿用上方模型"
            style="width: 100%"
          >
            <ElOption v-for="m in agentModelOptions" :key="m" :label="m" :value="m" />
          </ElSelect>
        </ElFormItem>

        <ElFormItem label="可用技能">
          <ElCheckboxGroup v-model="agentDialogForm.skills" class="skill-pick-group">
            <ElCheckbox v-for="sk in builtinSkillOptions" :key="sk.name" :value="sk.name">
              <span class="skill-pick-name">{{ sk.name }}</span>
              <span class="skill-pick-desc">{{ sk.description }}</span>
            </ElCheckbox>
          </ElCheckboxGroup>
          <div class="form-hint">
            勾选的内置技能会进入本智能体的「可用技能」清单，AI 按需读取其正文；技能列表中的自建技能始终全部可用，无需勾选
          </div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="agentDialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="saving" @click="onAgentDialogConfirm">确定</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="memoryDialogVisible"
      title="编辑项目记忆"
      :width="isMobile ? '92%' : '640px'"
      :close-on-click-modal="false"
      append-to-body
    >
      <ElInput
        v-model="memoryDialogText"
        type="textarea"
        :rows="14"
        resize="vertical"
        placeholder="项目背景、约定、常用路径等长期信息，例如：本项目词库位于 appfiles/static；改动词库后需同步 dic.md 与 DicDebug.vue 的补全列表……"
      />
      <div class="form-hint">
        全局一份，所有任务共享；每轮对话都会附带，供 AI 持续参考。与每个任务自动生成的「任务记忆」相互独立，留空表示不使用
      </div>
      <template #footer>
        <ElButton @click="memoryDialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="saving" @click="saveMemoryDialog">保存</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="skillDialogVisible"
      :title="skillDialogReadonly ? '查看技能（内置，只读）' : skillDialogEditing ? '编辑技能' : '添加技能'"
      :width="isMobile ? '92%' : '640px'"
      :close-on-click-modal="false"
      append-to-body
    >
      <ElForm :model="skillDialogForm" label-position="top">
        <ElFormItem label="名称">
          <ElInput v-model="skillDialogForm.name" :readonly="skillDialogReadonly" placeholder="技能名称，如「词库优化流程」" />
        </ElFormItem>

        <ElFormItem label="描述">
          <ElInput
            v-model="skillDialogForm.description"
            type="textarea"
            :rows="3"
            resize="vertical"
            :readonly="skillDialogReadonly"
            placeholder="说明「何时使用该技能」，如：当需要排查词库编译报错并修复时使用。描述会随系统提示给 AI，用于判断是否读取本技能"
          />
          <div class="form-hint">请写清适用场景；描述含糊或留空时，AI 可能不会主动读取该技能</div>
        </ElFormItem>

        <ElFormItem label="正文">
          <ElInput
            v-model="skillDialogForm.content"
            type="textarea"
            :rows="14"
            resize="vertical"
            :readonly="skillDialogReadonly"
            placeholder="技能的具体步骤与约定，AI 读取后按其执行（仅在 AI 调用 read_skill 时返回，不占用每轮上下文）"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton v-if="skillDialogReadonly" type="primary" @click="skillDialogVisible = false">关闭</ElButton>
        <template v-else>
          <ElButton @click="skillDialogVisible = false">取消</ElButton>
          <ElButton type="primary" :loading="saving" @click="onSkillDialogConfirm">确定</ElButton>
        </template>
      </template>
    </ElDialog>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

.global-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 24px;
  padding: 12px 16px;
  margin-bottom: 16px;
  background: var(--el-fill-color-light);
  border-radius: 8px;
}

.global-item {
  display: flex;
  align-items: center;
  gap: 8px;
}

.global-label {
  font-size: 14px;
  color: var(--el-text-color-regular);
}

.global-hint {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* 标签页：把「模型列表」与「智能体列表」分成两页，避免上下堆叠 */
.ai-tabs {
  margin-top: 4px;
}

.tab-label {
  display: inline-flex;
  align-items: center;
  gap: 6px;
}

.tab-count {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border-radius: 9px;
  background: var(--el-fill-color);
  color: var(--el-text-color-secondary);
  font-size: 11px;
  font-style: normal;
  line-height: 1;
}

/* 工具行：仅承载「添加」按钮，标题由标签页承担，避免重复堆叠 */
.section-head {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  margin-bottom: 12px;
}

.model-list {
  min-height: 120px;
  margin-bottom: 20px;
}

.model-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 16px;
  margin-bottom: 10px;
  border: 1px solid var(--el-border-color);
  border-radius: 8px;
  cursor: pointer;
  transition: border-color 0.2s, background-color 0.2s;
}

.model-card:hover {
  border-color: var(--el-color-primary-light-5);
}

.model-card.is-current {
  border-color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

/* 智能体卡片：带 selectable 的点击即设为默认智能体；技能卡片仅作管理列表，不响应点击选中 */
.agent-card {
  cursor: default;
}

.agent-card.selectable {
  cursor: pointer;
}

.card-main {
  flex: 1;
  min-width: 0;
}

.card-title-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  margin-bottom: 8px;
}

.card-name {
  font-size: 14px;
  font-weight: 600;
}

.card-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 18px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  word-break: break-all;
}

/* 技能描述：卡片内最多展示两行，超出省略，避免长描述撑高列表 */
.card-desc {
  margin-bottom: 6px;
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-text-color-regular);
  word-break: break-all;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

.card-actions {
  display: flex;
  flex-shrink: 0;
  gap: 8px;
}

/* 内置技能：随程序分发，卡片刻度内以文字代替按钮 */
.builtin-tip {
  align-self: center;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.form-hint {
  margin-top: 4px;
  flex-basis: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* 智能体弹窗的技能勾选：每项显示技能名称与描述（描述换行展示，便于判断该不该勾） */
.skill-pick-group {
  display: flex;
  flex-direction: column;
  gap: 4px;
  width: 100%;
}

.skill-pick-group :deep(.el-checkbox) {
  align-items: flex-start;
  height: auto;
  margin-right: 0;
}

.skill-pick-group :deep(.el-checkbox__input) {
  margin-top: 2px;
}

.skill-pick-group :deep(.el-checkbox__label) {
  line-height: 1.5;
  white-space: normal;
}

.skill-pick-name {
  display: block;
  color: var(--el-text-color-primary);
}

.skill-pick-desc {
  display: block;
  padding: 2px 0 4px;
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  /* 移动端：全局配置项各占一行，控件随剩余宽度伸缩 */
  .global-bar {
    gap: 12px;
  }

  .global-item {
    width: 100%;
  }

  .global-item :deep(.el-input-number),
  .global-item :deep(.el-select) {
    flex: 1 1 auto;
    min-width: 0;
  }

  .model-card {
    flex-direction: column;
    align-items: stretch;
  }

  .card-actions {
    justify-content: flex-end;
  }
}
</style>
