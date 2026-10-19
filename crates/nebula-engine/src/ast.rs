//! 词库正文 AST 与正文解析。

/// 框块类型与框开启 / 闭合识别统一由 [`crate::syntax`] 提供（文法唯一实现）。
pub use crate::syntax::{block_close, block_open, BlockKind};

/// 语句叶子。
#[derive(Debug, Clone)]
pub struct Stmt {
    pub line: i64,
    pub text: String,
}

/// 框块。
#[derive(Debug, Clone)]
pub struct Block {
    pub open: String,
    pub open_kind: BlockKind,
    pub open_line: i64,
    pub children: Vec<Node>,
    /// 0 表示未闭合。
    pub close_line: i64,
    /// 该框原始行（开启行到关闭行，含首尾）。
    pub raw: Vec<String>,
    pub raw_line_nums: Vec<i64>,
}

/// AST 节点。
#[derive(Debug, Clone)]
pub enum Node {
    Stmt(Stmt),
    Block(Block),
}

struct Frame {
    block: Block,
    raw_start: usize,
    depth: usize,
}

/// 把正文行解析为 AST 节点列表。
pub fn parse_body(body: &[String], line_nums: &[i64]) -> Vec<Node> {
    parse_body_with(body, line_nums, false)
}

/// 把正文行解析为 AST 节点列表。
///
/// `indent_if` 为真（Nebula2，默认语法）时，`如果>` / `<如果` 不再作为
/// 判断框识别——该模式下只允许 `如果:` 缩进模式；头部写 `//@Nebula` 可切回旧语法。
pub fn parse_body_with(body: &[String], line_nums: &[i64], indent_if: bool) -> Vec<Node> {
    let mut roots: Vec<Node> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();

    let line_num_at = |i: usize| -> i64 {
        if let Some(n) = line_nums.get(i) {
            if *n > 0 {
                return *n;
            }
        }
        (i + 1) as i64
    };

    fn push_node(roots: &mut Vec<Node>, stack: &mut Vec<Frame>, node: Node) {
        if let Some(top) = stack.last_mut() {
            top.block.children.push(node);
        } else {
            roots.push(node);
        }
    }

    // 缩进模式模式下 `如果>` / `<如果` 失效，只保留 `如果:` 缩进模式。
    let open_kind = |line: &str| -> Option<BlockKind> {
        let k = block_open(line)?;
        if indent_if && k == BlockKind::If {
            None
        } else {
            Some(k)
        }
    };
    let close_kind = |line: &str| -> Option<BlockKind> {
        let k = block_close(line)?;
        if indent_if && k == BlockKind::If {
            None
        } else {
            Some(k)
        }
    };

    // 关闭栈顶框并记录原始行。
    fn close_frame(
        stack: &mut Vec<Frame>,
        body: &[String],
        line_num_at: &dyn Fn(usize) -> i64,
        end_idx: usize,
    ) {
        if let Some(top) = stack.last_mut() {
            top.block.raw = body[top.raw_start..=end_idx].to_vec();
            top.block.raw_line_nums = (top.raw_start..=end_idx).map(|j| line_num_at(j)).collect();
        }
    }

    for (i, line) in body.iter().enumerate() {
        let ln = line_num_at(i);

        // 叶子框内部：只识别各自关闭标记。
        if let Some(top) = stack.last() {
            match top.block.open_kind {
                BlockKind::Json => {
                    if line == "<JSON" {
                        let end = i;
                        stack.last_mut().unwrap().block.close_line = ln;
                        close_frame(&mut stack, body, &line_num_at, end);
                        pop_and_reattach(&mut stack, &mut roots);
                    } else {
                        push_node(
                            &mut roots,
                            &mut stack,
                            Node::Stmt(Stmt {
                                line: ln,
                                text: line.clone(),
                            }),
                        );
                    }
                    continue;
                }
                BlockKind::NewJson | BlockKind::VarNewJson => {
                    if line.ends_with('{') || line.ends_with('[') {
                        stack.last_mut().unwrap().depth += 1;
                    }
                    if line == "}" || line == "]" || line == "}," || line == "]," {
                        let d = {
                            let t = stack.last_mut().unwrap();
                            t.depth -= 1;
                            t.depth
                        };
                        if d == 0 && (line == "}" || line == "]") {
                            let end = i;
                            stack.last_mut().unwrap().block.close_line = ln;
                            close_frame(&mut stack, body, &line_num_at, end);
                            pop_and_reattach(&mut stack, &mut roots);
                            continue;
                        }
                    }
                    push_node(
                        &mut roots,
                        &mut stack,
                        Node::Stmt(Stmt {
                            line: ln,
                            text: line.clone(),
                        }),
                    );
                    continue;
                }
                BlockKind::ValChain => {
                    if line == "<<<" {
                        let end = i;
                        stack.last_mut().unwrap().block.close_line = ln;
                        close_frame(&mut stack, body, &line_num_at, end);
                        pop_and_reattach(&mut stack, &mut roots);
                    } else {
                        push_node(
                            &mut roots,
                            &mut stack,
                            Node::Stmt(Stmt {
                                line: ln,
                                text: line.clone(),
                            }),
                        );
                    }
                    continue;
                }
                BlockKind::ValText => {
                    if line == "\"\"\"" {
                        let end = i;
                        stack.last_mut().unwrap().block.close_line = ln;
                        close_frame(&mut stack, body, &line_num_at, end);
                        pop_and_reattach(&mut stack, &mut roots);
                    } else {
                        push_node(
                            &mut roots,
                            &mut stack,
                            Node::Stmt(Stmt {
                                line: ln,
                                text: line.clone(),
                            }),
                        );
                    }
                    continue;
                }
                BlockKind::ValTextr => {
                    if line == "'''" {
                        let end = i;
                        stack.last_mut().unwrap().block.close_line = ln;
                        close_frame(&mut stack, body, &line_num_at, end);
                        pop_and_reattach(&mut stack, &mut roots);
                    } else {
                        push_node(
                            &mut roots,
                            &mut stack,
                            Node::Stmt(Stmt {
                                line: ln,
                                text: line.clone(),
                            }),
                        );
                    }
                    continue;
                }
                _ => {}
            }
        }

        // 关闭标记
        if let Some(k) = close_kind(line) {
            if let Some(top) = stack.last() {
                if top.block.open_kind == k {
                    let end = i;
                    stack.last_mut().unwrap().block.close_line = ln;
                    close_frame(&mut stack, body, &line_num_at, end);
                    pop_and_reattach(&mut stack, &mut roots);
                } else {
                    push_node(
                        &mut roots,
                        &mut stack,
                        Node::Stmt(Stmt {
                            line: ln,
                            text: line.clone(),
                        }),
                    );
                }
            } else {
                push_node(
                    &mut roots,
                    &mut stack,
                    Node::Stmt(Stmt {
                        line: ln,
                        text: line.clone(),
                    }),
                );
            }
            continue;
        }

        // 开启标记
        if let Some(k) = open_kind(line) {
            let b = Block {
                open: line.clone(),
                open_kind: k,
                open_line: ln,
                children: Vec::new(),
                close_line: 0,
                raw: Vec::new(),
                raw_line_nums: Vec::new(),
            };
            stack.push(Frame {
                block: b,
                raw_start: i,
                depth: 1,
            });
            // 注意：block 节点在关闭时才 push 到父容器；但若该元素本身已在父 children 中占位，
            // 与之等价：这里先不 push，关闭时统一 push。为保持「开启即占位」语义，
            // 我们在关闭时按原始行插入。此处采用「关闭时 push」策略（见 pop_and_reattach）。
            continue;
        }

        push_node(
            &mut roots,
            &mut stack,
            Node::Stmt(Stmt {
                line: ln,
                text: line.clone(),
            }),
        );
    }

    // 未闭合的框：原始行到末尾，并整体 push 到父容器。
    let remaining: Vec<Frame> = stack.drain(..).collect();
    for f in remaining {
        let mut b = f.block;
        b.raw = body[f.raw_start..].to_vec();
        b.raw_line_nums = (f.raw_start..body.len()).map(|j| line_num_at(j)).collect();
        // 未闭合框：直接挂到 roots（简化：不重建层级）。
        roots.push(Node::Block(b));
    }

    roots
}

/// 关闭栈顶框后，把它作为一个 Block 节点挂到新的栈顶（或 roots）。
fn pop_and_reattach(stack: &mut Vec<Frame>, roots: &mut Vec<Node>) {
    if let Some(f) = stack.pop() {
        let node = Node::Block(f.block);
        if let Some(top) = stack.last_mut() {
            top.block.children.push(node);
        } else {
            roots.push(node);
        }
    }
}
