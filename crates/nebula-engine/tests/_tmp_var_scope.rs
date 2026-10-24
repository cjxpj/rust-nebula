use nebula_engine::{dic_run, NebulaDic};

#[test]
fn tmp_var_scope_probe() {
    // A：函数内 var 在函数返回后是否仍可见（全局）
    let a = "\n[f]main\n$调$\nL=%L%\n\n[函数]调\nvar L:2\n";
    println!("A=[{}]", dic_run(&NebulaDic::from_text("a.n", a), "main"));

    // B：函数内隐式赋值在函数返回后是否可见（应不可见）
    let b = "\n[f]main\n$调$\nL=%L%\n\n[函数]调\nL:2\n";
    println!("B=[{}]", dic_run(&NebulaDic::from_text("b.n", b), "main"));

    // C：函数内 var 是否能被另一个函数读到
    let c = "\n[f]main\n$调$\n$调2$\n\n[函数]调\nvar L:2\n\n[函数]调2\n看:%L%\n";
    println!("C=[{}]", dic_run(&NebulaDic::from_text("c.n", c), "main"));

    // D：函数内隐式赋值能否被另一个函数读到（应不可见）
    let d = "\n[f]main\n$调$\n$调2$\n\n[函数]调\nL:2\n\n[函数]调2\n看:%L%\n";
    println!("D=[{}]", dic_run(&NebulaDic::from_text("d.n", d), "main"));
}
