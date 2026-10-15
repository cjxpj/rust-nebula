//! 词库正文 AST 与正文解析。

use crate::util::val_text_test;

/// 框块类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Func,
    If,
    Match,
    For,
    ForEach,
    Json,
    NewJson,
    VarNewJson,
    ValChain,
    ValText,
    ValTextr,
    Try,
}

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

/// 识别「框开启」行，返回框类型。
pub fn block_open(line: &str) -> Option<BlockKind> {
    if line.len() > 7 && line.starts_with("如果>") {
        return Some(BlockKind::If);
    }
    if line.len() > 7 && line.starts_with("匹配>") {
        return Some(BlockKind::Match);
    }
    if line.starts_with("判断循环>") && line.len() > "判断循环>".len() {
        return Some(BlockKind::For);
    }
    if line.starts_with("循环>") {
        return Some(BlockKind::For);
    }
    // 死循环框：`死循环>` / `死循环>变量` … `<循环`，永不自动退出（靠 >中断 / >终止循环 退出）。
    if line.starts_with("死循环>") {
        return Some(BlockKind::For);
    }
    if line.starts_with("遍历>") {
        return Some(BlockKind::ForEach);
    }
    // 文本框：`"""`（内容插值 `%变量%`）；纯文本框：`'''`（内容原样）。
    // 开启行可带变量名前缀（`变量名:"""`）与行间分隔符后缀（`"""分隔符`）。
    if line.starts_with("\"\"\"") {
        return Some(BlockKind::ValText);
    }
    if line.starts_with("'''") {
        return Some(BlockKind::ValTextr);
    }
    if line == "JSON>[" || line == "JSON>{" {
        return Some(BlockKind::NewJson);
    }
    if line.starts_with("JSON>") {
        return Some(BlockKind::Json);
    }
    if line == "#:>>>" {
        return Some(BlockKind::ValChain);
    }
    if line.starts_with("#:执行函数>") || line.starts_with("执行函数>") {
        return Some(BlockKind::Func);
    }

    let (vt, vp, vs) = val_text_test(line);
    if vt == 6 {
        if !vp.is_empty() {
            if vs.starts_with("执行函数>") {
                return Some(BlockKind::Func);
            }
            if vs.starts_with("函数>") {
                return Some(BlockKind::Func);
            }
            if vs.starts_with("测试>") {
                return Some(BlockKind::Try);
            }
        }
        match vs.as_str() {
            "{" | "[" => {
                if !vp.contains("->") {
                    return Some(BlockKind::VarNewJson);
                }
            }
            ">>>" => return Some(BlockKind::ValChain),
            _ => {}
        }
        if vs.starts_with("\"\"\"") {
            return Some(BlockKind::ValText);
        }
        if vs.starts_with("'''") {
            return Some(BlockKind::ValTextr);
        }
    }
    None
}

/// 识别「框关闭」标记行。
pub fn block_close(line: &str) -> Option<BlockKind> {
    match line {
        "<函数" => Some(BlockKind::Func),
        "<如果" => Some(BlockKind::If),
        "<匹配" => Some(BlockKind::Match),
        "<循环" => Some(BlockKind::For),
        "<遍历" => Some(BlockKind::ForEach),
        "<JSON" => Some(BlockKind::Json),
        "<测试" => Some(BlockKind::Try),
        _ => None,
    }
}

/// 把正文行解析为 AST 节点列表。
pub fn parse_body(body: &[String], line_nums: &[i64]) -> Vec<Node> {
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

    // 关闭栈顶框并记录原始行。
    fn close_frame(stack: &mut Vec<Frame>, body: &[String], line_num_at: &dyn Fn(usize) -> i64, end_idx: usize) {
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
                        push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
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
                    push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
                    continue;
                }
                BlockKind::ValChain => {
                    if line == "<<<" {
                        let end = i;
                        stack.last_mut().unwrap().block.close_line = ln;
                        close_frame(&mut stack, body, &line_num_at, end);
                        pop_and_reattach(&mut stack, &mut roots);
                    } else {
                        push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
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
                        push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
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
                        push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
                    }
                    continue;
                }
                _ => {}
            }
        }

        // 关闭标记
        if let Some(k) = block_close(line) {
            if let Some(top) = stack.last() {
                if top.block.open_kind == k {
                    let end = i;
                    stack.last_mut().unwrap().block.close_line = ln;
                    close_frame(&mut stack, body, &line_num_at, end);
                    pop_and_reattach(&mut stack, &mut roots);
                } else {
                    push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
                }
            } else {
                push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
            }
            continue;
        }

        // 开启标记
        if let Some(k) = block_open(line) {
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

        push_node(&mut roots, &mut stack, Node::Stmt(Stmt { line: ln, text: line.clone() }));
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
