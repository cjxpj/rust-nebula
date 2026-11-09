pub use crate::syntax::{block_close, block_open, BlockKind};

#[derive(Debug, Clone)]
pub struct Stmt {
    pub line: i64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub open: String,
    pub open_kind: BlockKind,
    pub open_line: i64,
    pub children: Vec<Node>,
    pub close_line: i64,
    pub raw: Vec<String>,
    pub raw_line_nums: Vec<i64>,
}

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
    parse_body_with(body, line_nums)
}

/// 把正文行解析为 AST 节点列表。
pub fn parse_body_with(body: &[String], line_nums: &[i64]) -> Vec<Node> {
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

    let open_kind = block_open;
    let close_kind = block_close;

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

        if let Some(top) = stack.last() {
            match top.block.open_kind {
                BlockKind::Json => {
                    if line == crate::syntax::JSON_CLOSE {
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

        // `匹配:表达式` 既可能是匹配块头，也可能是给同名变量赋值：按后续分支结构消歧。
        let t = line.trim();
        let open = if crate::syntax::is_match_block_header(body, i) {
            Some(BlockKind::Match)
        } else if t.len() > "匹配:".len() && t.starts_with("匹配:") {
            None
        } else {
            open_kind(line)
        };
        if let Some(k) = open {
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

    let remaining: Vec<Frame> = stack.drain(..).collect();
    for f in remaining {
        let mut b = f.block;
        b.raw = body[f.raw_start..].to_vec();
        b.raw_line_nums = (f.raw_start..body.len()).map(|j| line_num_at(j)).collect();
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
