import * as Blockly from 'blockly'

// 基于 zelos 的渲染器修正。
//
// 词库里的函数积木（如「设置头部」）同时声明了值输出（output）与语句连接
// （previous / next），这样它既能当参数用（圆形积木），也能独立成行。
// 在 zelos 下以语句身份堆叠时会出现两个错位问题：
//
// 1. 只要有 output，zelos 就按「值」的形状在左侧预留宽度并画一个圆帽，
//    于是这一行积木比上方的帽子积木向左凸出一段；
// 2. zelos 的 getInRowSpacing_ 只给「圆角 + 连接」补足 notchOffset，
//    而带 output 的积木底行左角是「方角」（宽度为 0），会落到默认的
//    MEDIUM_PADDING，比纯语句积木少 4px，使每级子积木再向左漂移 4px。
//
// 因此这里做两点修正：
//   - 位于语句链中（output 未连接、previous 或 next 已连接）时，把它的值
//     形状换成零宽扁平形状，左侧不再预留宽度、不再画圆帽；
//   - 方角与上下连接之间的间距改为 notchOffset，与纯语句积木对齐。

const Types = Blockly.blockRendering.Types

// 积木是否以「语句」身份处于语句链中：有值输出但未作为值被使用，
// 且已经通过 previous / next 连到了别的积木上。
function inStatementChain(block) {
  const output = block.outputConnection
  if (!output || output.isConnected()) return false
  const previous = block.previousConnection
  const next = block.nextConnection
  return !!((previous && previous.isConnected()) || (next && next.isConnected()))
}

class NebulaConstantProvider extends Blockly.zelos.ConstantProvider {
  shapeFor(connection) {
    const shape = super.shapeFor(connection)
    const block = connection?.getSourceBlock?.()
    if (
      !block ||
      block.outputConnection !== connection ||
      !shape?.isDynamic ||
      !inStatementChain(block)
    ) {
      return shape
    }
    // 零宽扁平形状：宽度与偏移都是 0，且不绘制任何左侧轮廓
    this.flatShape_ ||= Object.assign({}, shape, {
      width: () => 0,
      connectionOffsetX: () => 0,
      pathDown: () => '',
      pathUp: () => '',
      pathRightDown: () => '',
      pathRightUp: () => '',
    })
    return this.flatShape_
  }
}

class NebulaRenderInfo extends Blockly.zelos.RenderInfo {
  getInRowSpacing_(prev, next) {
    // 方角（带 output 的积木其左角是方角，宽度为 0）与上下连接之间，
    // 需要补足整个 notchOffset，才能和圆角积木（圆角宽度 + 补足量）对齐
    if (
      prev &&
      Types.isLeftSquareCorner(prev) &&
      next &&
      (Types.isPreviousConnection(next) || Types.isNextConnection(next))
    ) {
      return next.notchOffset
    }
    return super.getInRowSpacing_(prev, next)
  }
}

class NebulaDrawer extends Blockly.zelos.Drawer {
  drawLeft_() {
    // 语句链中省略左侧圆帽，让路径直接闭合为竖直直线
    if (this.info_.outputConnection?.isDynamicShape && inStatementChain(this.block_)) {
      this.positionOutputConnection_()
      this.outlinePath_ += 'z'
      return
    }
    super.drawLeft_()
  }
}

class NebulaRenderer extends Blockly.zelos.Renderer {
  makeConstants_() {
    return new NebulaConstantProvider()
  }

  makeRenderInfo_(block) {
    return new NebulaRenderInfo(this, block)
  }

  makeDrawer_(block, info) {
    return new NebulaDrawer(block, info)
  }
}

export const NEBULA_RENDERER = 'nebulaflat'

let registered = false

// 注册渲染器并返回其名称，可直接作为 Blockly.inject 的 renderer 选项
export function registerNebulaRenderer() {
  if (!registered) {
    registered = true
    Blockly.blockRendering.register(NEBULA_RENDERER, NebulaRenderer)
  }
  return NEBULA_RENDERER
}
