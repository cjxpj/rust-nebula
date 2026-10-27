import * as Blockly from 'blockly'
import { FUNC_CATEGORY_BY_NAME, FUNC_CATEGORY_ORDER, FUNC_SUBGROUPS } from './funcGroups.js'
import { FUNC_ARG_DEFAULTS, METHOD_ARG_DEFAULTS } from './funcArgDefaults.js'

const COLOURS = {
  结构: 210,
  变量: 330,
  流程: 120,
  输出: 45,
  数据: 260,
  扩展: 285,
}

const FUNC_COLOURS = [
  330,
  20,
  330,
  120,
  90,
  60,
  200,
  100,
  320,
  205,
  240,
  250,
  215,
  150,
  175,
  260,
  55,
  225,
  265,
  75,
  310,
  355,
  230,
  165,
]

// 用于给工具箱分类设置色标（分类色标需为 CSS 可用的颜色字符串）
function hueToHex(hue) {
  const h = (((Number(hue) % 360) + 360) % 360) / 60
  const c = 0.65 * 0.45
  const x = c * (1 - Math.abs((h % 2) - 1))
  const m = 0.65 - c
  const rgb = [
    [c, x, 0],
    [x, c, 0],
    [0, c, x],
    [0, x, c],
    [x, 0, c],
    [c, 0, x],
  ][Math.floor(h) % 6]
  return '#' + rgb.map((n) => Math.round((n + m) * 255).toString(16).padStart(2, '0')).join('')
}

// 工具箱分类色标：手工分类取自身配色，函数分类与积木保持同一取色规则
function categoryColour(name) {
  const hand = {
    运行: COLOURS.结构,
    变量与文本: COLOURS.变量,
    判断逻辑: COLOURS.流程,
    JSON: COLOURS.数据,
    扩展积木: COLOURS.扩展,
  }[name]
  if (hand !== undefined) return hueToHex(hand)
  const index = Math.max(0, FUNC_CATEGORY_ORDER.indexOf(name))
  return hueToHex(FUNC_COLOURS[index % FUNC_COLOURS.length])
}

// 旧写法（1|2、..N）与空串 / 非法规则 → { initial: 0, max: 0 }。
function parseRule(rule) {
  const p = String(rule || '').trim()
  if (p.endsWith('..')) {
    const v = Number(p.slice(0, -2))
    return Number.isFinite(v) ? { initial: v, max: Infinity } : { initial: 0, max: 0 }
  }
  const v = Number(p)
  return Number.isFinite(v) ? { initial: v, max: v } : { initial: 0, max: 0 }
}

const FUNC_BLOCK_META = {}

const FUNC_BLOCK_PREFIX = 'nebulaFn_'

// 函数名 → 块类型（名称直接进类型，保证工作区 JSON 在函数顺序变化后仍可还原）
function funcBlockType(name) {
  return FUNC_BLOCK_PREFIX + name
}

// 方法积木按完整块类型查（方法名在不同类之间会重名），函数积木按函数名查。
function funcArgDefault(blockType, fnName, index) {
  const args = METHOD_ARG_DEFAULTS[blockType] || FUNC_ARG_DEFAULTS[fnName]
  return (args && args[index]) || `参数${index + 1}`
}

// 生成一个内置函数/方法块的参数槽（值输入 + 文本影子块，未连接积木时直接填写文本）
function appendFuncArg(block, index) {
  const meta = FUNC_BLOCK_META[block.type] || {}
  const input = block.appendValueInput('ARG' + index).setCheck('String')
  input.connection.setShadowState({
    type: 'nebulaText',
    fields: { TEXT: funcArgDefault(block.type, meta.name, index) },
  })
}

// 参数槽数量的上下限（最少 min 个，最多 cap 个）
function argBounds(block) {
  const meta = FUNC_BLOCK_META[block.type] || {}
  const min = Number(meta.min) || 0
  return { min, cap: Number(meta.cap) || min }
}

// 参数增减按钮的图标（内联 SVG，免依赖媒体文件）
function argButtonIcon(kind) {
  const path = kind === 'add' ? 'M8 3v10M3 8h10' : 'M3 8h10'
  const svg =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">' +
    `<path d="${path}" fill="none" stroke="#00000099" stroke-width="2.5" stroke-linecap="round"/>` +
    '</svg>'
  return 'data:image/svg+xml,' + encodeURIComponent(svg)
}

const TRIGGER_ICON_URL =
  'data:image/svg+xml,' +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">' +
      '<circle cx="12" cy="12" r="11" fill="#ffffff"/>' +
      `<path d="M9.5 6.5 L17.5 12 L9.5 17.5 Z" fill="${hueToHex(COLOURS.结构)}"/>` +
      '</svg>'
  )

const TRIGGER_ICON_ARG = { type: 'field_image', src: TRIGGER_ICON_URL, width: 20, height: 20, alt: '运行' }

// 创建单个参数增减按钮字段（图标不参与工程序列化，仅按状态重新生成）
function argButtonField(block, kind) {
  const label = kind === 'del' ? '减少参数' : '增加参数'
  const field = new Blockly.FieldImage(argButtonIcon(kind), 18, 18, label, () =>
    changeArgCount(block, kind === 'del' ? -1 : 1)
  )
  field.SERIALIZABLE = false
  return field
}

// 独立成一行且排在所有参数槽之后，配合 setInputsInline(true) 即位于积木最右侧。
function attachArgButtons(block, min, cap) {
  if (cap <= min) return
  const row = block.appendDummyInput('ARG_BTNS')
  row.appendField(argButtonField(block, 'del'), 'ARG_DEL')
  row.appendField(argButtonField(block, 'add'), 'ARG_ADD')
}

// 此时立即 render 会把值输入槽的影子积木算成 0×0，导致输入框看不见）。
function refreshArgButtons(block, optRender) {
  const { min, cap } = argBounds(block)
  const current = Number(block.paramCount_) || min
  const del = block.getField('ARG_DEL')
  const add = block.getField('ARG_ADD')
  let changed = false
  if (del) {
    const want = current > min
    if (del.isVisible() !== want) {
      del.setVisible(want)
      changed = true
    }
  }
  if (add) {
    const want = current < cap
    if (add.isVisible() !== want) {
      add.setVisible(want)
      changed = true
    }
  }
  if (changed && optRender !== false) block.render()
}

// 点击 +/- ：增减一个参数槽，越界不响应
function changeArgCount(block, delta) {
  const { min, cap } = argBounds(block)
  const current = Number(block.paramCount_) || min
  const next = Math.max(min, Math.min(cap, current + delta))
  if (next === current) return
  setTimeout(() => rebuildFuncArgs(block, next), 0)
}

// 重排函数块的参数槽数量（optRender 传 false 供 init / 反序列化阶段使用）
function rebuildFuncArgs(block, count, optRender) {
  const meta = FUNC_BLOCK_META[block.type]
  if (!meta) return
  const cap = Number(meta.cap) || 0
  const n = Math.max(0, Math.min(cap, count))
  block.paramCount_ = n
  for (let i = 0; i < n; i++) {
    if (!block.getInput('ARG' + i)) appendFuncArg(block, i)
  }
  for (let i = n; i < n + 64; i++) {
    if (block.getInput('ARG' + i)) block.removeInput('ARG' + i)
  }
  if (block.getInput('ARG_BTNS')) block.moveInputBefore('ARG_BTNS', null)
  refreshArgButtons(block, optRender)
}

// 自动挑选不冲突的赋值变量名（默认「结果」，已被占用时追加序号）
function uniqueAssignName(ws) {
  const used = new Set()
  for (const b of ws.getAllBlocks(false)) {
    if (b.type !== 'nbc_set_var') continue
    const f = b.getField('NAME')
    if (f) used.add(String(f.getValue() || '').trim())
  }
  const base = '结果'
  if (!used.has(base)) return base
  for (let i = 2; i < 1000; i++) {
    const n = base + i
    if (!used.has(n)) return n
  }
  return base + Date.now()
}

// 游离的积木就地搬入（保持原位置）；已嵌在其它积木里的复制一份，避免破坏原有结构。
function wrapRoundBlockWithAssign(block) {
  const ws = block && block.workspace
  if (!ws || ws.isFlyout || block.isInFlyout || !block.outputConnection) return
  const xy = block.getRelativeToSurfaceXY()
  const nested = !!block.getParent()
  Blockly.Events.setGroup(true)
  try {
    const wrapper = Blockly.serialization.blocks.append(
      { type: 'nbc_set_var', fields: { NAME: uniqueAssignName(ws), OP: 'set' } },
      ws,
      { recordUndo: true }
    )
    const input = wrapper && wrapper.getInput('V')
    if (!input) return
    let inner = block
    if (nested) {
      const state = Blockly.serialization.blocks.save(block, { addCoordinates: false })
      inner = state ? Blockly.serialization.blocks.append(state, ws, { recordUndo: true }) : null
      if (!inner || !inner.outputConnection) return
    } else if (block.outputConnection.isConnected()) {
      block.outputConnection.disconnect()
    }
    input.connection.connect(inner.outputConnection)
    wrapper.moveTo(new Blockly.utils.Coordinate(xy.x, xy.y + (nested ? 60 : 0)))
    return wrapper
  } finally {
    Blockly.Events.setGroup(false)
  }
}

const QUICK_ASSIGN_MENU_ID = 'nebula_quick_assign'
function registerQuickAssignMenu() {
  const registry = Blockly.ContextMenuRegistry.registry
  if (registry.getItem(QUICK_ASSIGN_MENU_ID)) return
  registry.register({
    id: QUICK_ASSIGN_MENU_ID,
    scopeType: Blockly.ContextMenuRegistry.ScopeType.BLOCK,
    displayText: '赋予变量并执行',
    weight: 0,
    preconditionFn(scope) {
      const b = scope.block
      if (!b || !b.outputConnection) return 'hidden'
      if (b.isInFlyout || !b.workspace || b.workspace.isFlyout) return 'hidden'
      if (typeof b.isShadow === 'function' && b.isShadow()) return 'hidden'
      return 'enabled'
    },
    callback(scope) {
      wrapRoundBlockWithAssign(scope.block)
    },
  })
}

// 注册全部内置函数积木（重复调用安全；函数清单变化时补注册新函数）
function registerBuiltinFunctionBlocks(funcs) {
  const list = Array.isArray(funcs) ? funcs : []
  for (const f of list) {
    if (!f || !f.name) continue
    const name = String(f.name)
    const type = funcBlockType(name)
    if (Blockly.Blocks[type]) continue
    const rule = String(f.rule || (f.no_arg ? '0' : '1'))
    const { initial, max } = parseRule(rule)
    const cap = Number.isFinite(max) ? max : initial + 8
    const category = FUNC_CATEGORY_BY_NAME[name] || '其他工具'
    const colourIndex = Math.max(0, FUNC_CATEGORY_ORDER.indexOf(category))
    const colour = FUNC_COLOURS[colourIndex % FUNC_COLOURS.length]
    FUNC_BLOCK_META[type] = { name, rule, min: 0, max, cap, initial, category }

    Blockly.Blocks[type] = {
      init() {
        const head = this.appendDummyInput('HEAD')
        head.appendField(name)
        for (let i = 0; i < initial; i++) appendFuncArg(this, i)
        attachArgButtons(this, 0, cap)
        this.paramCount_ = initial
        this.setInputsInline(true)
        this.setOutput(true, null)
        this.setPreviousStatement(true, null)
        this.setNextStatement(true, null)
        this.setColour(colour)
        refreshArgButtons(this, false)
        this.setTooltip(
          `${name}\n参数规则：${rule}（最多 ${Number.isFinite(max) ? max + ' 个' : '不限'}）\n` +
            `分类：${category}`
        )
      },
      saveExtraState() {
        return { paramCount: this.paramCount_ }
      },
      loadExtraState(state) {
        const n = Number(state && state.paramCount)
        if (!Number.isFinite(n)) return
        this.paramCount_ = null
        rebuildFuncArgs(this, n, false)
      },
    }
  }
}

const METHOD_BLOCK_PREFIX = 'nebulaMethod_'

// 后端 methodCallName 取「.」之后的方法名；旧的无前缀类型继续兼容载入。
function methodBlockType(className, name) {
  return METHOD_BLOCK_PREFIX + className + '.' + name
}

const METHOD_CLASSES = [
  {
    key: '创建HTML',
    category: 'HTML',
    legacy: true,
    methods: [
      ['设置页面标题', '1', false],
      ['设置语言', '1', false],
      ['设置样式', '1', false],
      ['设置背景', '1', false],
      ['设置元信息', '2', false],
      ['设置图标', '1', false],
      ['设置脚本', '1', false],
      ['创建布局', '2', true],
      ['设置属性', '2', false],
      ['设置标题', '3', false],
      ['设置文本', '2', false],
      ['设置按钮', '4', false],
      ['设置链接', '3', false],
      ['设置图片', '3', false],
      ['设置输入框', '4', false],
      ['设置列表', '1..', false],
      ['设置分割线', '0', false],
      ['设置原始', '1', false],
      ['获取', '1', true],
    ],
  },
  {
    key: '创建WS',
    category: 'WS',
    methods: [
      ['设置跨域', '1', false],
      ['设置词库路径', '1', false],
      ['设置访问路径', '1', false],
      ['设置变量', '2', false],
    ],
  },
  {
    key: '创建执行',
    category: '词库运行',
    methods: [
      ['设置执行模式', '1', false],
      ['禁用函数', '1..', false],
      ['删除禁用函数', '1..', false],
      ['允许函数', '1..', false],
      ['删除允许函数', '1..', false],
      ['设置变量', '2', false],
      ['注入函数', '2..', false],
      ['删除注入函数', '1..', false],
      ['清空注入函数', '0', false],
      ['引入', '1..', false],
      ['执行', '2', true],
      ['执行文件', '2', true],
    ],
  },
  {
    key: '创建服务器',
    category: '访问',
    methods: [
      ['启动', '0', false],
      ['设置路由词库', '1', false],
      ['关闭', '0', false],
      ['设置变量', '2', false],
      ['设置跨域', '1', false],
      ['设置核心服务器', '0', false],
      ['设置BeerFrp', '4', false],
    ],
  },
  {
    key: '创建访问',
    category: '访问',
    methods: [
      ['切换GET', '0', false],
      ['切换POST', '1', false],
      ['切换PUT', '1', false],
      ['切换DELETE', '1', false],
      ['切换PATCH', '1', false],
      ['切换HEAD', '0', false],
      ['切换OPTIONS', '0', false],
      ['禁用跳转', '0', false],
      ['启用跳转', '0', false],
      ['设置头部', '1', false],
      ['设置超时', '1', false],
      ['POST', '1', false],
      ['POST文件', '3', false],
      ['发送', '0', false],
      ['全部内容', '0', true],
      ['内容', '0', true],
      ['获取流式数据', '0', true],
    ],
  },
  {
    key: '终端',
    category: '终端',
    methods: [
      ['异步执行', '0', false],
      ['执行目录', '1', false],
      ['执行', '0', true],
      ['解码器', '1', false],
      ['变量', '1', false],
      ['断开', '0', false],
      ['输入', '1', false],
    ],
  },
  {
    key: '创建mysql',
    category: 'MySQL 数据库',
    methods: [
      ['PING', '0', false],
      ['执行', '1..', true],
      ['切换数据库', '1', false],
      ['写', '3', false],
      ['读', '3', true],
      ['删除文件', '1', false],
      ['删除文件夹', '1', false],
      ['关闭', '0', false],
    ],
  },
  {
    key: '打开sqlite',
    category: 'SQLite 数据库',
    methods: [
      ['写', '3', false],
      ['读', '3', true],
      ['执行', '1..', true],
      ['删除文件', '1', false],
      ['删除文件夹', '1', false],
      ['关闭', '0', false],
    ],
  },
  {
    key: '创建邮件',
    category: '系统与工具',
    methods: [
      ['发送', '3', false],
      ['发送HTML', '3', false],
    ],
  },
  {
    key: '腾讯接口',
    category: '系统与工具',
    methods: [['调用', '1', true]],
  },
  {
    key: '创建字典',
    category: '变量',
    methods: [
      ['设置', '2..', false],
      ['获取', '0', true],
    ],
  },
  {
    key: '创建画布',
    category: '绘图',
    methods: [
      ['获取', '1', true],
      ['旋转', '2', false],
      ['圆角', '2', false],
      ['灰度', '0', false],
      ['全图马赛克', '1', false],
      ['字体', '1', false],
      ['大小', '1', false],
      ['设置颜色', '4', false],
      ['文本', '7', false],
      ['文本换行', '4', false],
      ['点', '3', false],
      ['线', '5', false],
      ['喷漆', '8', false],
      ['波浪', '7', false],
      ['油漆桶', '3', false],
      ['方形', '6', false],
      ['方形描边', '6', false],
      ['椭圆', '5', false],
      ['椭圆描边', '5', false],
      ['圆形', '6', false],
      ['圆形描边', '6', false],
      ['多边形', '3..', false],
      ['多边形描边', '2..', false],
      ['图片', '8', false],
      ['圆弧', '6', false],
      ['随机点', '1', false],
      ['随机线条', '1', false],
      ['高斯模糊', '4', false],
      ['马赛克', '4', false],
      ['虚线', '7', false],
      ['二维码', '1', false],
      ['插图', '2', false],
      ['圆形裁剪', '2', false],
      ['伽马值', '1', false],
      ['模糊', '1', false],
      ['锐化', '1', false],
      ['对比度', '1', false],
      ['亮度', '1', false],
      ['饱和度', '1', false],
    ],
  },
  {
    key: '下载文件',
    category: '文件操作',
    methods: [
      ['进度', '0', true],
      ['速度', '0', true],
      ['已下载', '0', true],
      ['总大小', '0', true],
      ['状态', '0', true],
      ['错误', '0', true],
    ],
  },
]

// 方法积木配色：与其所在工具箱分类保持同色
function methodCategoryColour(category) {
  return FUNC_COLOURS[Math.max(0, FUNC_CATEGORY_ORDER.indexOf(category)) % FUNC_COLOURS.length]
}

// 注册单个方法积木（type 为完整块类型，重复调用安全）
function registerMethodBlock(type, className, name, rule, asValue, category, colour) {
  if (Blockly.Blocks[type]) return
  const { initial, max } = parseRule(rule)
  const cap = Number.isFinite(max) ? max : initial + 8
  FUNC_BLOCK_META[type] = { name, rule, min: 0, max, cap, initial, category, asValue: !!asValue }

  Blockly.Blocks[type] = {
    init() {
      const head = this.appendDummyInput('HEAD')
      head.appendField('对象')
      head.appendField(new Blockly.FieldTextInput('H'), 'VAR')
      head.appendField('.' + name)
      for (let i = 0; i < initial; i++) appendFuncArg(this, i)
      attachArgButtons(this, 0, cap)
      this.paramCount_ = initial
      this.setInputsInline(true)
      if (asValue) this.setOutput(true, null)
      this.setPreviousStatement(true, null)
      this.setNextStatement(true, null)
      this.setColour(colour)
      refreshArgButtons(this, false)
      this.setTooltip(
        `$对象.方法 参数$ —— 调用 ${className} 对象的「${name}」方法` +
          `${asValue ? '（返回结果，可作值接住）' : ''}\n` +
          `参数规则：${rule}（最多 ${Number.isFinite(max) ? max + ' 个' : '不限'}）`
      )
    },
    saveExtraState() {
      return { paramCount: this.paramCount_ }
    },
    loadExtraState(state) {
      const n = Number(state && state.paramCount)
      if (!Number.isFinite(n)) return
      this.paramCount_ = null
      rebuildFuncArgs(this, n, false)
    },
  }
}

// 注册全部对象方法积木（重复调用安全）
function registerMethodBlocks() {
  for (const cls of METHOD_CLASSES) {
    const colour = methodCategoryColour(cls.category)
    for (const [name, rule, asValue] of cls.methods) {
      registerMethodBlock(methodBlockType(cls.key, name), cls.key, name, rule, asValue, cls.category, colour)
      if (cls.legacy) {
        registerMethodBlock(METHOD_BLOCK_PREFIX + name, cls.key, name, rule, asValue, cls.category, colour)
      }
    }
  }
}

const IF_MAX_ELIF = 8

// 当前已添加的「否则如果」分支数（输入名 ELIFCOND0.. 连续，逐一探测）
function ifElifCount(block) {
  let n = 0
  while (n <= IF_MAX_ELIF && block.getInput('ELIFCOND' + n)) n++
  return n
}

// 字段图标与目标一致时跳过赋值，避免 onchange 因自身改动反复触发
function setFieldIcon(field, icon) {
  if (field && field.getValue() !== icon) field.setValue(icon)
}

// 按当前分支 / 「否则」状态刷新三个按钮：无可删分支、已达上限、否则区非空时置灰
function refreshIfButtons(block) {
  if (!block.getInput('IFCTRL')) return
  const count = ifElifCount(block)
  const hasElse = block.hasElse_ !== false
  const canDelElif = count > 0 && !block.getInputTargetBlock('ELIFDO' + (count - 1))
  const canAddElif = count < IF_MAX_ELIF
  const canToggleElse = !hasElse || !block.getInputTargetBlock('ELSE')
  setFieldIcon(block.getField('IF_ELIF_DEL'), argButtonIcon('del', !canDelElif))
  setFieldIcon(block.getField('IF_ELIF_ADD'), argButtonIcon('add', !canAddElif))
  setFieldIcon(block.getField('IF_ELSE_TOGGLE'), argButtonIcon(hasElse ? 'del' : 'add', !canToggleElse))
}

// 追加一个「否则如果」分支（条件 + 执行体），插到控制行之前保持分支顺序
function appendIfElif(block, index) {
  const cond = block.appendValueInput('ELIFCOND' + index).setCheck('String')
  cond.appendField('否则如果')
  cond.connection.setShadowState({ type: 'nebulaText', fields: { TEXT: '%变量% == 1' } })
  block.appendStatementInput('ELIFDO' + index)
  block.moveInputBefore('ELIFCOND' + index, 'IFCTRL')
  block.moveInputBefore('ELIFDO' + index, 'IFCTRL')
}

// 结构变更后统一刷新：按钮态 + 重新排版 + 画布尺寸（按钮刷新函数由调用方给出）
function commitBlockLayout(block, refreshButtons) {
  refreshButtons(block)
  if (block.rendered) block.render()
  const ws = block.workspace
  if (ws && typeof ws.resizeContents === 'function') ws.resizeContents()
}

// 点击 +：增加一个「否则如果」分支
function addIfElif(block) {
  const count = ifElifCount(block)
  if (count >= IF_MAX_ELIF) return
  setTimeout(() => {
    appendIfElif(block, count)
    commitBlockLayout(block, refreshIfButtons)
  }, 0)
}

// 点击 −：删除最后一个「否则如果」分支（仅当其执行体为空时可用）
function removeIfElif(block) {
  const count = ifElifCount(block)
  if (count === 0) return
  const index = count - 1
  if (block.getInputTargetBlock('ELIFDO' + index)) return
  setTimeout(() => {
    block.removeInput('ELIFCOND' + index)
    block.removeInput('ELIFDO' + index)
    commitBlockLayout(block, refreshIfButtons)
  }, 0)
}

// 点击控制行最左侧的 −/+：收起或展开「否则」区（收起前要求该区为空）
function toggleIfElse(block) {
  const hasElse = block.hasElse_ !== false
  if (hasElse && block.getInputTargetBlock('ELSE')) return
  setTimeout(() => {
    block.hasElse_ = !hasElse
    const input = block.getInput('ELSE')
    if (input) input.setVisible(block.hasElse_)
    commitBlockLayout(block, refreshIfButtons)
  }, 0)
}

const MATCH_MAX_CASE = 16

// 当前已添加的「如果」分支数（输入名 CASE0.. 连续，逐一探测）
function matchCaseCount(block) {
  let n = 0
  while (n <= MATCH_MAX_CASE && block.getInput('CASE' + n)) n++
  return n
}

// 按当前分支 / 「否则」状态刷新三个按钮：无可删分支、已达上限、默认区非空时置灰
function refreshMatchButtons(block) {
  if (!block.getInput('MATCHCTRL')) return
  const count = matchCaseCount(block)
  const hasElse = block.hasCaseElse_ !== false
  const canDelCase = count > 0 && !block.getInputTargetBlock('CASEBODY' + (count - 1))
  const canAddCase = count < MATCH_MAX_CASE
  const canToggleElse = !hasElse || !block.getInputTargetBlock('ELSE')
  setFieldIcon(block.getField('MATCH_ELSE_TOGGLE'), argButtonIcon(hasElse ? 'del' : 'add', !canToggleElse))
  setFieldIcon(block.getField('MATCH_CASE_DEL'), argButtonIcon('del', !canDelCase))
  setFieldIcon(block.getField('MATCH_CASE_ADD'), argButtonIcon('add', !canAddCase))
}

// 追加一个「如果」分支（值 + 执行体），插到控制行之前保持分支顺序
function appendMatchCase(block, index) {
  const row = block.appendDummyInput('CASE' + index)
  row.appendField('如果')
  row.appendField(new Blockly.FieldTextInput('值'), 'CASEVAL' + index)
  block.appendStatementInput('CASEBODY' + index)
  block.moveInputBefore('CASE' + index, 'MATCHCTRL')
  block.moveInputBefore('CASEBODY' + index, 'MATCHCTRL')
}

// 点击 +：增加一个「如果」分支
function addMatchCase(block) {
  const count = matchCaseCount(block)
  if (count >= MATCH_MAX_CASE) return
  setTimeout(() => {
    appendMatchCase(block, count)
    commitBlockLayout(block, refreshMatchButtons)
  }, 0)
}

// 点击 −：删除最后一个「如果」分支（仅当其执行体为空时可用）
function removeMatchCase(block) {
  const count = matchCaseCount(block)
  if (count === 0) return
  const index = count - 1
  if (block.getInputTargetBlock('CASEBODY' + index)) return
  setTimeout(() => {
    block.removeInput('CASE' + index)
    block.removeInput('CASEBODY' + index)
    commitBlockLayout(block, refreshMatchButtons)
  }, 0)
}

// 点击控制行最左侧的 −/+：收起或展开「否则」区（收起前要求该区为空）
function toggleMatchElse(block) {
  const hasElse = block.hasCaseElse_ !== false
  if (hasElse && block.getInputTargetBlock('ELSE')) return
  setTimeout(() => {
    block.hasCaseElse_ = !hasElse
    const input = block.getInput('ELSE')
    if (input) input.setVisible(block.hasCaseElse_)
    commitBlockLayout(block, refreshMatchButtons)
  }, 0)
}

const JSON_MAX_ROW = 16

// 当前已添加的行数（输入名 VAL0.. 连续，逐一探测）
function jsonRowCount(block) {
  let n = 0
  while (n <= JSON_MAX_ROW && block.getInput('VAL' + n)) n++
  return n
}

// 按当前行数刷新 +/- 按钮：无可删行、已达上限时置灰
function refreshJsonButtons(block) {
  if (!block.getInput('JSONCTRL')) return
  const count = jsonRowCount(block)
  setFieldIcon(block.getField('JSON_ROW_DEL'), argButtonIcon('del', count === 0))
  setFieldIcon(block.getField('JSON_ROW_ADD'), argButtonIcon('add', count >= JSON_MAX_ROW))
}

// 追加一行「键 [键] [=] 值 [值]」，插到控制行之前保持行顺序
function appendJsonRow(block, index) {
  const row = block.appendValueInput('VAL' + index).setCheck('String')
  row.appendField('键')
  row.appendField(new Blockly.FieldTextInput('键'), 'KEY' + index)
  row.appendField(
    new Blockly.FieldDropdown([
      ['=', '='],
      [':=（数字/数组）', ':='],
    ]),
    'MODE' + index
  )
  row.appendField('值')
  row.connection.setShadowState({ type: 'nebulaText', fields: { TEXT: '值' } })
  block.moveInputBefore('VAL' + index, 'JSONCTRL')
}

// 点击 +：增加一行
function addJsonRow(block) {
  const count = jsonRowCount(block)
  if (count >= JSON_MAX_ROW) return
  setTimeout(() => {
    appendJsonRow(block, count)
    commitBlockLayout(block, refreshJsonButtons)
  }, 0)
}

// 点击 −：删除最后一行（可删至空，与「JSON:变量={}」空体往返一致）
function removeJsonRow(block) {
  const count = jsonRowCount(block)
  if (count === 0) return
  setTimeout(() => {
    block.removeInput('VAL' + (count - 1))
    commitBlockLayout(block, refreshJsonButtons)
  }, 0)
}

// ================= 手写积木 =================

function registerHandBlocks() {
  if (Blockly.Blocks.nbc_trigger) return
  Blockly.defineBlocksWithJsonArray([
    {
      type: 'nbc_trigger',
      style: { hat: 'cap' },
      message0: '%1 当 收到 %2',
      args0: [TRIGGER_ICON_ARG, { type: 'field_input', name: 'NAME', text: '触发词' }],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip: '普通词条：触发词独占一行，下方拼接的积木就是正文（正文行之间不能有空行）。词条之间用空行分隔，故本积木只能作为积木堆的开头',
    },
    {
      type: 'nbc_trigger_func',
      style: { hat: 'cap' },
      message0: '%1 当 调用函数 %2 参数列表 %3',
      args0: [
        TRIGGER_ICON_ARG,
        { type: 'field_input', name: 'NAME', text: '函数名' },
        { type: 'field_input', name: 'RULE', text: '' },
      ],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip:
        '函数触发词：生成 [函数]名（如 [函数]打招呼），可由其它词条用「执行函数」调用；' +
        '「参数列表」留空表示无参数，填 `甲,乙=默认值` 生成 [函数]名(甲,乙=默认值)；下方拼接的积木就是正文',
    },
    {
      type: 'nbc_trigger_public_func',
      style: { hat: 'cap' },
      message0: '%1 当 调用公开函数 %2 参数列表 %3',
      args0: [
        TRIGGER_ICON_ARG,
        { type: 'field_input', name: 'NAME', text: '函数名' },
        { type: 'field_input', name: 'RULE', text: '' },
      ],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip:
        '公开函数触发词：生成 [公开函数]名（如 [公开函数]打招呼），对外公开、可被自动引入库清单/其他词库使用；' +
        '「参数列表」留空表示无参数，填 `甲,乙=默认值` 生成 [公开函数]名(甲,乙=默认值)；下方拼接的积木就是正文',
    },
    {
      type: 'nbc_trigger_inner',
      style: { hat: 'cap' },
      message0: '%1 当 内部调用 %2',
      args0: [TRIGGER_ICON_ARG, { type: 'field_input', name: 'NAME', text: '内部名' }],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip: '内部触发词：生成 [内部]名（如 [内部]戳一戳），只能被本词库内部调用；下方拼接的积木就是正文',
    },
    {
      type: 'nbc_trigger_class_func',
      style: { hat: 'cap' },
      message0: '%1 当 调用方法 %2.%3 参数列表 %4',
      args0: [
        TRIGGER_ICON_ARG,
        { type: 'field_input', name: 'CLASS', text: '类名' },
        { type: 'field_input', name: 'NAME', text: '方法名' },
        { type: 'field_input', name: 'RULE', text: '' },
      ],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip:
        '写在类里的函数方法触发词，如 [函数:类名]方法名；「参数列表」留空表示无参数，' +
        '填 `甲` 生成 [函数:类名]方法名(甲)；下方拼接的积木就是正文',
    },
    {
      type: 'nbc_trigger_class_inner',
      style: { hat: 'cap' },
      message0: '%1 当 内部调用方法 %2.%3',
      args0: [
        TRIGGER_ICON_ARG,
        { type: 'field_input', name: 'CLASS', text: '类名' },
        { type: 'field_input', name: 'NAME', text: '方法名' },
      ],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip: '写在类里的内部方法触发词，如 [内部:类名]方法名；下方拼接的积木就是正文',
    },
    {
      type: 'nbc_middleware',
      style: { hat: 'cap' },
      message0: '%1 当 每次执行',
      args0: [TRIGGER_ICON_ARG],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip:
        '写在文件开头到第一个空行之间：$引入$、//@资源、初始化赋值等，每次执行都会经过（相当于中间件）；' +
        '下方拼接的积木就是文件头部内容。只执行一次的初始化请用「初始化」积木',
    },
    {
      type: 'nbc_init',
      style: { hat: 'cap' },
      message0: '%1 当 词库加载',
      args0: [TRIGGER_ICON_ARG],
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip: '词库首次加载时只执行一次（[函数]初始化），由引擎自动调用；下方拼接的积木就是正文，内容为空时不写入文件',
    },
    {
      type: 'nbc_global_import',
      message0: '全局引入 %1',
      args0: [{ type: 'field_input', name: 'PATH', text: '工具函数.n' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.扩展,
      tooltip: '文件级全局引入，生成 $引入 工具函数.n$；被引入的函数对整个词库共享',
    },
    {
      type: 'nbc_import',
      message0: '引入 %1',
      args0: [{ type: 'field_input', name: 'PATH', text: '工具函数.n' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.扩展,
      tooltip: '引入本地词库文件 / 目录 / 机器人函数，如 $引入 dic/*$、$引入 @QQBot$',
    },
    {
      type: 'nbc_import_as',
      message0: '引入 %1 赋值给 %2',
      args0: [
        { type: 'field_input', name: 'PATH', text: '我的包' },
        { type: 'field_input', name: 'NAME', text: '甲' },
      ],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.扩展,
      tooltip:
        '赋予值形式引入：变量:$引入 路径$，把整个包打包成实例赋给变量，' +
        '之后用 $变量.方法 参数$ 调用',
    },
    {
      type: 'nbc_comment',
      message0: '// 注释 %1',
      args0: [{ type: 'field_input', name: 'TEXT', text: '说明' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.结构,
      tooltip: '普通注释行（块的开启 / 闭合行行尾不能加注释）',
    },

    {
      type: 'nbc_set_var',
      message0: '变量 %1 %2 值 %3',
      args0: [
        { type: 'field_input', name: 'NAME', text: '变量名' },
        {
          type: 'field_dropdown',
          name: 'OP',
          options: [
            ['=', 'set'],
            ['+=', 'add'],
            ['-=', 'sub'],
            ['::（原样不解析）', 'raw'],
          ],
        },
        { type: 'input_value', name: 'V', check: 'String', shadow: { type: 'nebulaText', fields: { TEXT: '' } } },
      ],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.变量,
      tooltip: '赋值：变量名:值；追加：变量名+:值；相减：变量名-:值；原样：变量名::值。赋空值留空即可',
    },
    {
      type: 'nbc_var_get',
      message0: '%% %1 %%',
      args0: [{ type: 'field_input', name: 'NAME', text: '变量名' }],
      output: 'String',
      colour: COLOURS.变量,
      tooltip: '读取变量，输出 %变量名%',
    },
    {
      type: 'nebulaText',
      message0: '%1',
      args0: [{ type: 'field_input', name: 'TEXT', text: '文本' }],
      output: 'String',
      colour: COLOURS.输出,
      tooltip: '普通文本（可直接写 %变量% 插值）',
    },
    {
      type: 'nbc_quoted_text',
      message0: '"%1"',
      args0: [{ type: 'field_input', name: 'TEXT', text: '文本' }],
      output: 'String',
      colour: COLOURS.输出,
      tooltip:
        '引号文本：用 "" 包裹整段文本（内部的 " 转义为 \\"、$ 转义为 \\$），\n' +
        '适合作为含空格的参数，如 $创建HTML "Nebula 词库"$',
    },
    {
      type: 'nbc_expr',
      message0: '[ %1 ]',
      args0: [{ type: 'field_input', name: 'EXPR', text: '%变量%+1' }],
      output: 'String',
      colour: COLOURS.输出,
      tooltip: '算术表达式（[...] 内不要写空格，整个 [...] 会被当成一个参数）',
    },
    {
      type: 'nbc_textblock',
      message0: '文本框 %1 分隔符 %2',
      args0: [
        { type: 'field_input', name: 'NAME', text: '内容' },
        { type: 'field_input', name: 'SEP', text: '%换行%' },
      ],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.数据,
      tooltip: '多行文本赋值：整块内容按分隔符连接后赋给变量（本框不输出），之后用 %变量名% 读取',
    },
    {
      type: 'nbc_try',
      message0: '测试框 变量 %1',
      args0: [{ type: 'field_input', name: 'NAME', text: '错误' }],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip:
        '报错捕获框：try 变量: + 缩进正文\n' +
        '框内语句照常执行；某行报错时立即终止框内后续语句，把函数自带的原始报错信息赋给变量，' +
        '继续执行框之后的语句（>终止 不被捕获）',
    },
    {
      type: 'nbc_raw',
      message0: '词块 %1',
      args0: [
        {
          type: 'input_value',
          name: 'V',
          check: 'String',
          shadow: { type: 'nebulaText', fields: { TEXT: '>跳过' } },
        },
      ],
      previousStatement: null,
      nextStatement: null,
      colour: 0,
      tooltip:
        '原样写一行词库语句：槽里可直接填文本，也可插入圆形积木（函数 / 变量 / 表达式等），\n' +
        '生成的行就是该积木的文本（行内 %变量% 会插值）',
    },

    {
      type: 'nbc_loop_count',
      message0: '循环 %1 次 变量 %2',
      args0: [
        { type: 'input_value', name: 'COUNT', check: 'String', shadow: { type: 'nebulaText', fields: { TEXT: '10' } } },
        { type: 'field_input', name: 'VAR', text: 'i' },
      ],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '循环框：循环:变量=次数 + 缩进正文',
    },
    {
      type: 'nbc_loop_range',
      message0: '循环 %1 从 %2 到 %3',
      args0: [
        { type: 'field_input', name: 'VAR', text: 'i' },
        {
          type: 'input_value',
          name: 'FROM',
          check: 'String',
          shadow: { type: 'nebulaText', fields: { TEXT: '0' } },
        },
        {
          type: 'input_value',
          name: 'TO',
          check: 'String',
          shadow: { type: 'nebulaText', fields: { TEXT: '14' } },
        },
      ],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '循环框：循环:变量=起始~结束 + 缩进正文（范围分隔符只有 ~）',
    },
    {
      type: 'nbc_loop_while',
      message0: '条件循环 %1',
      args0: [
        { type: 'input_value', name: 'COND', check: 'String', shadow: { type: 'nebulaText', fields: { TEXT: '%变量% < 10' } } },
      ],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '条件循环：条件循环:条件 + 缩进正文（循环内必须有条件变化，避免死循环）',
    },
    {
      type: 'nbc_loop_forever',
      message0: '无限循环 计数变量 %1',
      args0: [{ type: 'field_input', name: 'VAR', text: 'i' }],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '无限循环框：条件循环: + 缩进正文；填变量名写成 条件循环:变量（无限循环 + 计数变量）。永不自动退出，必须用 >终止循环 / >中断 自行退出，慎用',
    },
    {
      type: 'nbc_foreach',
      message0: '遍历 %1 %2 %3 = %4',
      args0: [
        {
          type: 'field_dropdown',
          name: 'MODE',
          options: [
            ['键,值', 'kv'],
            ['值', 'v'],
          ],
        },
        { type: 'field_input', name: 'KEY', text: '键' },
        { type: 'field_input', name: 'VAL', text: '值' },
        {
          type: 'input_value',
          name: 'TARGET',
          check: 'String',
          shadow: { type: 'nebulaText', fields: { TEXT: '%数据%' } },
        },
      ],
      message1: '%1',
      args1: [{ type: 'input_statement', name: 'BODY' }],
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '遍历框：遍历:键,值=数据 + 缩进正文（循环体内用 >终止遍历 退出）',
    },
    {
      type: 'nbc_break',
      message0: '中断循环',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>中断：退出当前循环',
    },
    {
      type: 'nbc_continue',
      message0: '跳过本次',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>跳过：跳到当前这一层的下一次循环',
    },
    {
      type: 'nbc_stop',
      message0: '终止执行体',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>终止：终止当前执行体（词条正文里结束本次执行，[函数] 里只结束该函数；不接受文案）',
    },
    {
      type: 'nbc_return',
      message0: '返回',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>返回：终止当前执行体（与 >终止 同义，可带文案；[函数] 里只结束该函数）',
    },
    {
      type: 'nbc_stop_loop',
      message0: '终止循环',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>终止循环：退出循环',
    },
    {
      type: 'nbc_stop_foreach',
      message0: '终止遍历',
      previousStatement: null,
      nextStatement: null,
      colour: COLOURS.流程,
      tooltip: '>终止遍历：退出遍历',
    },

  ])

  Blockly.Blocks.nbc_if = {
    init() {
      const cond = this.appendValueInput('COND').setCheck('String')
      cond.appendField('如果')
      cond.connection.setShadowState({ type: 'nebulaText', fields: { TEXT: '%变量% == 1' } })
      this.appendStatementInput('DO')
      this.appendStatementInput('ELSE').appendField('否则')
      const ctrl = this.appendDummyInput('IFCTRL')
      const toggleElse = new Blockly.FieldImage(
        argButtonIcon('del', false),
        18,
        18,
        '否则区：收起 / 展开（收起前需为空）',
        () => toggleIfElse(this)
      )
      const delElif = new Blockly.FieldImage(
        argButtonIcon('del', true),
        18,
        18,
        '删除最后一个否则如果分支（执行体需为空）',
        () => removeIfElif(this)
      )
      const addElif = new Blockly.FieldImage(
        argButtonIcon('add', false),
        18,
        18,
        '增加否则如果分支',
        () => addIfElif(this)
      )
      delElif.SERIALIZABLE = false
      addElif.SERIALIZABLE = false
      toggleElse.SERIALIZABLE = false
      ctrl.appendField(toggleElse, 'IF_ELSE_TOGGLE')
      ctrl.appendField('否则如果')
      ctrl.appendField(delElif, 'IF_ELIF_DEL')
      ctrl.appendField(addElif, 'IF_ELIF_ADD')
      this.moveInputBefore('IFCTRL', 'ELSE')
      this.hasElse_ = true
      this.setInputsInline(false)
      this.setPreviousStatement(true)
      this.setNextStatement(true)
      this.setColour(COLOURS.流程)
      this.setTooltip(
        '判断框：如果:条件 / 否则如果:条件（可多个）/ 否则；' +
          '条件可用 $判断 a == b$ 返回 true/false'
      )
      refreshIfButtons(this)
    },
    onchange(event) {
      if (event && event.isUiEvent) return
      refreshIfButtons(this)
    },
    saveExtraState() {
      return { elifCount: ifElifCount(this), hasElse: this.hasElse_ !== false }
    },
    loadExtraState(state) {
      const n = Math.max(0, Math.min(IF_MAX_ELIF, Number(state && state.elifCount) || 0))
      for (let i = 0; i < n; i++) appendIfElif(this, i)
      this.hasElse_ = !state || state.hasElse !== false
      const input = this.getInput('ELSE')
      if (input) input.setVisible(this.hasElse_)
      refreshIfButtons(this)
    },
  }

  Blockly.Blocks.nbc_match = {
    init() {
      const expr = this.appendValueInput('EXPR').setCheck('String')
      expr.appendField('匹配')
      expr.connection.setShadowState({ type: 'nebulaText', fields: { TEXT: '%参数0%' } })
      this.appendStatementInput('ELSE').appendField('否则')
      const ctrl = this.appendDummyInput('MATCHCTRL')
      const toggleElse = new Blockly.FieldImage(
        argButtonIcon('del', false),
        18,
        18,
        '否则区：收起 / 展开（收起前需为空）',
        () => toggleMatchElse(this)
      )
      const delCase = new Blockly.FieldImage(
        argButtonIcon('del', true),
        18,
        18,
        '删除最后一个如果分支（执行体需为空）',
        () => removeMatchCase(this)
      )
      const addCase = new Blockly.FieldImage(
        argButtonIcon('add', false),
        18,
        18,
        '增加如果分支',
        () => addMatchCase(this)
      )
      delCase.SERIALIZABLE = false
      addCase.SERIALIZABLE = false
      toggleElse.SERIALIZABLE = false
      ctrl.appendField(toggleElse, 'MATCH_ELSE_TOGGLE')
      ctrl.appendField('如果')
      ctrl.appendField(delCase, 'MATCH_CASE_DEL')
      ctrl.appendField(addCase, 'MATCH_CASE_ADD')
      this.moveInputBefore('MATCHCTRL', 'ELSE')
      this.hasCaseElse_ = true
      this.setInputsInline(false)
      this.setPreviousStatement(true)
      this.setNextStatement(true)
      this.setColour(COLOURS.流程)
      this.setTooltip('匹配框：匹配:表达式 / 如果:值|值 / 否则')
      refreshMatchButtons(this)
    },
    onchange(event) {
      if (event && event.isUiEvent) return
      refreshMatchButtons(this)
    },
    saveExtraState() {
      return { caseCount: matchCaseCount(this), hasElse: this.hasCaseElse_ !== false }
    },
    loadExtraState(state) {
      const n = Math.max(0, Math.min(MATCH_MAX_CASE, Number(state && state.caseCount) || 0))
      for (let i = 0; i < n; i++) appendMatchCase(this, i)
      this.hasCaseElse_ = !state || state.hasElse !== false
      const input = this.getInput('ELSE')
      if (input) input.setVisible(this.hasCaseElse_)
      refreshMatchButtons(this)
    },
  }

  Blockly.Blocks.nbc_json = {
    init() {
      const head = this.appendDummyInput('JSONHEAD')
      head.appendField('JSON构建')
      head.appendField(new Blockly.FieldTextInput('数据'), 'NAME')
      head.appendField('=')
      head.appendField(
        new Blockly.FieldDropdown([
          ['对象 {}', 'obj'],
          ['数组 []', 'arr'],
        ]),
        'KIND'
      )
      const ctrl = this.appendDummyInput('JSONCTRL')
      const delRow = new Blockly.FieldImage(
        argButtonIcon('del', false),
        18,
        18,
        '删除最后一行（键=值）',
        () => removeJsonRow(this)
      )
      const addRow = new Blockly.FieldImage(
        argButtonIcon('add', false),
        18,
        18,
        '增加一行（键=值）',
        () => addJsonRow(this)
      )
      delRow.SERIALIZABLE = false
      addRow.SERIALIZABLE = false
      ctrl.appendField(delRow, 'JSON_ROW_DEL')
      ctrl.appendField(addRow, 'JSON_ROW_ADD')
      appendJsonRow(this, 0)
      this.setInputsInline(false)
      this.setPreviousStatement(true)
      this.setNextStatement(true)
      this.setColour(COLOURS.数据)
      this.setTooltip('JSON构建：JSON:变量={} / 键=值（可多行）；键支持 a->a=b 多层路径，行尾不能带逗号')
      refreshJsonButtons(this)
    },
    onchange(event) {
      if (event && event.isUiEvent) return
      refreshJsonButtons(this)
    },
    saveExtraState() {
      return { rowCount: jsonRowCount(this) }
    },
    loadExtraState(state) {
      const n = Math.max(0, Math.min(JSON_MAX_ROW, Number(state && state.rowCount) || 0))
      for (let i = 0; i < n; i++) {
        if (!this.getInput('VAL' + i)) appendJsonRow(this, i)
      }
      refreshJsonButtons(this)
    },
  }
}

const HAND_CATEGORIES = [
  ['运行', ['nbc_trigger', 'nbc_trigger_func', 'nbc_trigger_public_func', 'nbc_trigger_inner', 'nbc_trigger_class_func', 'nbc_trigger_class_inner', 'nbc_middleware', 'nbc_init']],
  ['变量与文本', ['nbc_set_var', 'nbc_var_get', 'nebulaText', 'nbc_quoted_text', 'nbc_expr', 'nbc_textblock', 'nbc_raw']],
  [
    '判断逻辑',
    [
      'nbc_if',
      'nbc_match',
      'nbc_loop_count',
      'nbc_loop_range',
      'nbc_loop_while',
      'nbc_loop_forever',
      'nbc_foreach',
      'nbc_try',
      'nbc_break',
      'nbc_continue',
      'nbc_stop',
      'nbc_return',
      'nbc_stop_loop',
      'nbc_stop_foreach',
    ],
  ],
  ['JSON', ['nbc_json']],
]

const EXT_CATEGORY = '扩展积木'
const EXT_BLOCKS = ['nbc_global_import', 'nbc_import', 'nbc_import_as']

const HAND_FUNC_MERGE = {
  变量与文本: ['变量', '字符串'],
  判断逻辑: ['流程控制'],
  JSON: ['JSON'],
}

const CATEGORY_EXTRA_BLOCKS = {}
for (const cls of METHOD_CLASSES) {
  const types = cls.methods.map(([name]) => methodBlockType(cls.key, name))
  if (!CATEGORY_EXTRA_BLOCKS[cls.category]) CATEGORY_EXTRA_BLOCKS[cls.category] = []
  CATEGORY_EXTRA_BLOCKS[cls.category].push(...types)
}

// 它的背景矩形会在运行时被撑满整个飞出面板宽度、文本居中，样式见 BlockCoding.vue。
function groupedBlockContents(types, groups, restLabel = '其他') {
  const hasNamed = (groups || []).some(([label]) => label)
  if (!hasNamed) return types.map((type) => ({ kind: 'block', type }))
  const available = new Set(types)
  const used = new Set()
  const sections = []
  for (const [label, names] of groups) {
    const group = []
    for (const n of names) {
      const t = funcBlockType(n)
      if (available.has(t) && !used.has(t)) {
        used.add(t)
        group.push(t)
      }
    }
    if (group.length) sections.push([label, group])
  }
  const rest = types.filter((t) => !used.has(t))
  if (rest.length) sections.push([restLabel, rest])
  if (sections.length < 2) return types.map((type) => ({ kind: 'block', type }))
  const contents = []
  for (const [label, group] of sections) {
    contents.push({ kind: 'label', text: label, 'web-class': 'nebula-flyout-divider' })
    for (const t of group) contents.push({ kind: 'block', type: t })
  }
  return contents
}

// 构造工具箱：手工积木分类 + 内置函数分类（全量函数，按分类归入各自分类）+ 末尾扩展积木
export function buildToolbox(funcs) {
  const list = Array.isArray(funcs) ? funcs : []

  const byCategory = new Map()
  for (const f of list) {
    if (!f || !f.name) continue
    const type = funcBlockType(f.name)
    if (!Blockly.Blocks[type]) continue
    const category = FUNC_CATEGORY_BY_NAME[f.name] || '其他工具'
    if (!byCategory.has(category)) byCategory.set(category, [])
    byCategory.get(category).push(type)
  }

  const categories = HAND_CATEGORIES.map(([name, types]) => {
    const contents = types.map((type) => ({ kind: 'block', type }))
    for (const c of HAND_FUNC_MERGE[name] || []) {
      const merged = byCategory.get(c) || []
      if (!merged.length) continue
      contents.push({ kind: 'label', text: c, 'web-class': 'nebula-flyout-divider' })
      for (const type of merged) contents.push({ kind: 'block', type })
    }
    return {
      kind: 'category',
      name,
      colour: categoryColour(name),
      contents,
    }
  })

  const mergedFuncCategories = new Set(Object.values(HAND_FUNC_MERGE).flat())
  for (const category of FUNC_CATEGORY_ORDER) {
    if (mergedFuncCategories.has(category)) continue
    const types = byCategory.get(category) || []
    const extra = CATEGORY_EXTRA_BLOCKS[category] || []
    if (!types.length && !extra.length) continue
    const contents = groupedBlockContents(types, FUNC_SUBGROUPS[category])
    if (extra.length) {
      if (contents.some((c) => c.kind === 'label')) {
        contents.push({ kind: 'label', text: '对象方法', 'web-class': 'nebula-flyout-divider' })
      }
      for (const type of extra) contents.push({ kind: 'block', type })
    }
    categories.push({
      kind: 'category',
      name: category,
      colour: categoryColour(category),
      contents,
    })
  }
  categories.push({
    kind: 'category',
    name: EXT_CATEGORY,
    colour: categoryColour(EXT_CATEGORY),
    contents: EXT_BLOCKS.map((type) => ({ kind: 'block', type })),
  })
  return { kind: 'categoryToolbox', contents: categories }
}

// 注册全部积木（手工积木 + 内置函数积木 + 对象方法积木），重复调用安全。
export function setupNebulaBlocks(funcs) {
  registerHandBlocks()
  registerBuiltinFunctionBlocks(funcs)
  registerMethodBlocks()
  registerQuickAssignMenu()
}

// 取「文本承载块」的文本：nebulaText 读字段 TEXT，其余类型返回 null。
function nebulaTextValueOf(node) {
  if (!node || node.type !== 'nebulaText') return null
  const t = node.fields && node.fields.TEXT
  return typeof t === 'string' ? t : ''
}

// （已去掉外层引号并反转义），否则是原样文本。
function splitCallArgs(inner) {
  const out = []
  let buf = ''
  let inQuote = false
  let quoted = false
  for (let i = 0; i < inner.length; i++) {
    const ch = inner[i]
    if (ch === '\\' && i + 1 < inner.length && (inner[i + 1] === '"' || inner[i + 1] === '$')) {
      buf += inner[i + 1]
      i++
      continue
    }
    if (ch === '"') {
      if (inQuote) {
        out.push({ text: buf, quoted: true })
        buf = ''
        inQuote = false
        quoted = false
        continue
      }
      if (buf) {
        buf += ch
        continue
      }
      inQuote = true
      quoted = true
      continue
    }
    if (!inQuote && /\s/.test(ch)) {
      if (buf || quoted) out.push({ text: buf, quoted })
      buf = ''
      quoted = false
      continue
    }
    buf += ch
  }
  if (buf || quoted) out.push({ text: buf, quoted })
  return out
}

// 参数的源文本形态（引号参数还原为 "…"），用于参数合并时保持调用文本一致。
function argSource(arg) {
  if (!arg.quoted) return arg.text
  return '"' + arg.text.replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\$/g, '\\$') + '"'
}

// 参数支持 "…" 引号形态（含空格），与其在 .n 中的语义一致。
function parseCallText(text) {
  if (typeof text !== 'string') return null
  const t = text.trim()
  if (t.length <= 2 || !t.startsWith('$') || !t.endsWith('$')) return null
  const inner = t.slice(1, -1)
  if (!inner) return null
  for (let i = 0; i < inner.length; i++) {
    if (inner[i] === '$' && inner[i - 1] !== '\\') return null
  }
  const parts = splitCallArgs(inner)
  if (!parts.length || parts[0].quoted) return null
  return { callee: parts[0].text, args: parts.slice(1) }
}

// 都装不下时取 cap 最大者，把多余参数并回最后一个参数（保证调用文本与原文一致）。
function fitCallType(candidates, args) {
  if (!candidates.length) return null
  const fitting = candidates.find((c) => args.length >= c.min && args.length <= c.cap)
  if (fitting) return { type: fitting.type, args }
  const best = candidates.slice().sort((a, b) => b.cap - a.cap)[0]
  if (args.length > best.cap && best.cap >= 1) {
    const merged = args.slice(0, best.cap - 1)
    merged.push({ text: args.slice(best.cap - 1).map(argSource).join(' '), quoted: false })
    return { type: best.type, args: merged }
  }
  return null
}

// 内置函数块候选（块类型即前缀 + 函数名）
function funcCandidates(name) {
  const type = funcBlockType(name)
  const meta = FUNC_BLOCK_META[type]
  if (!meta || !Blockly.Blocks[type]) return []
  return [{ type, min: meta.min, cap: meta.cap }]
}

// needValue 为 true 时只保留「可作值使用」的方法块。
function methodCandidates(name, needValue) {
  const legacy = METHOD_BLOCK_PREFIX + name
  const out = []
  for (const type of Object.keys(FUNC_BLOCK_META)) {
    if (!type.startsWith(METHOD_BLOCK_PREFIX)) continue
    const meta = FUNC_BLOCK_META[type]
    if (meta.name !== name || !Blockly.Blocks[type]) continue
    if (needValue && !meta.asValue) continue
    out.push({ type, min: meta.min, cap: meta.cap })
  }
  out.sort((a, b) => (b.type === legacy) - (a.type === legacy))
  return out
}

// needValue 为 true 表示该调用位于值槽（只能用「可作值使用」的积木）。
function callBlockSpecFromText(rawText, needValue) {
  const call = parseCallText(rawText)
  if (!call) return null
  const { callee, args } = call
  const dot = callee.indexOf('.')
  const isMethod = dot > 0 && dot < callee.length - 1
  const name = isMethod ? callee.slice(dot + 1) : callee
  const candidates = isMethod ? methodCandidates(name, needValue) : funcCandidates(name)
  const fit = fitCallType(candidates, args)
  if (!fit) return null
  const spec = { type: fit.type }
  if (isMethod) spec.fields = { VAR: callee.slice(0, dot) }
  spec.extraState = { paramCount: fit.args.length }
  if (fit.args.length) {
    spec.inputs = {}
    fit.args.forEach((arg, i) => {
      spec.inputs['ARG' + i] = arg.quoted
        ? { block: { type: 'nbc_quoted_text', fields: { TEXT: arg.text } } }
        : { shadow: { type: 'nebulaText', fields: { TEXT: arg.text } } }
    })
  }
  return spec
}

// 把调用积木规格并入原节点，保留位置 / 编号 / 后续链 / 图标（注释）等元信息。
function applyCallSpec(node, spec) {
  const kept = {}
  for (const key of ['id', 'x', 'y', 'collapsed', 'next', 'icons']) {
    if (node[key] !== undefined) kept[key] = node[key]
  }
  for (const key of Object.keys(node)) delete node[key]
  Object.assign(node, spec, kept)
}

// 3) 值槽里承载调用文本的文本影子块，同样替换为真实调用积木。
export function migrateLegacyBlockJson(state) {
  const seen = new Set()
  const visit = (node) => {
    if (!node || typeof node !== 'object' || seen.has(node)) return
    seen.add(node)
    if (Array.isArray(node)) {
      for (const item of node) visit(item)
      return
    }
    if (node.type === 'nbc_raw' && node.fields && Object.prototype.hasOwnProperty.call(node.fields, 'RAW')) {
      const text = node.fields.RAW
      delete node.fields.RAW
      node.inputs = node.inputs || {}
      if (!node.inputs.V) node.inputs.V = { shadow: { type: 'nebulaText', fields: { TEXT: text } } }
    }
    if (node.type === 'nbc_raw' && node.inputs && node.inputs.V) {
      const holder = node.inputs.V.shadow || node.inputs.V.block
      const text = nebulaTextValueOf(holder)
      const spec = text !== null ? callBlockSpecFromText(text, false) : null
      if (spec) applyCallSpec(node, spec)
    }
    if (node.inputs) {
      for (const slot of Object.values(node.inputs)) {
        if (!slot || typeof slot !== 'object') continue
        const text = nebulaTextValueOf(slot.shadow || slot.block)
        if (text === null) continue
        const spec = callBlockSpecFromText(text, true)
        if (!spec) continue
        delete slot.shadow
        slot.block = spec
      }
    }
    for (const key of Object.keys(node)) visit(node[key])
  }
  visit(state)
  return state
}
