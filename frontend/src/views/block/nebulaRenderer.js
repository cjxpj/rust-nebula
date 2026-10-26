import * as Blockly from 'blockly'

const Types = Blockly.blockRendering.Types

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
