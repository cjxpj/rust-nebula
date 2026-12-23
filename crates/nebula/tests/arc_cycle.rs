//! 作用域链的引用环：父帧只被弱引用，子帧不替父帧续命。

use std::collections::HashMap;
use std::sync::Arc;

use nebula::runtime::core::value::{Val, Value};

/// 父帧存活时，子帧仍能沿链读到变量。
#[test]
fn child_reads_parent_while_parent_alive() {
    let parent = Val::arc();
    parent.set_raw("名字", Value::Str("父".into()));
    let child = Val::arc();
    child.set_parent(Some(parent.clone()));

    assert!(matches!(
        child.get_raw("名字"),
        Some(Value::Str(ref s)) if s == "父"
    ));
    assert!(child.has_parent());
}

/// 外部释放父帧后，子帧只保留弱引用，不再把父帧拖住。
#[test]
fn child_does_not_keep_parent_alive() {
    let parent = Val::arc();
    parent.set_raw("名字", Value::Str("父".into()));
    let child = Val::arc();
    child.set_parent(Some(parent.clone()));
    let weak_parent = Arc::downgrade(&parent);

    drop(parent);

    assert!(
        weak_parent.upgrade().is_none(),
        "父帧应被释放：子帧对父帧的引用必须是弱引用"
    );
    assert!(!child.has_parent());
    assert!(child.parent().is_none());
    assert!(child.get_raw("名字").is_none());
}

/// 作用域 ⇄ 函数值的双向持有（父强持子、子旧式强持父）曾形成环；
/// 现在子帧对父帧是弱引用，整组对象可以被回收。
#[test]
fn scope_and_function_value_cycle_is_reclaimed() {
    let scope = Val::arc();
    let funcv = Val::arc();
    let weak_func = Arc::downgrade(&funcv);

    funcv.set_parent(Some(scope.clone()));
    funcv.set_assign_parent(Some(scope.clone()));
    // 模拟「函数值被存进当前帧的类成员表」，作用域因此强持有函数值。
    scope.set_class(Some(Arc::new(HashMap::from([(
        "回调".to_string(),
        funcv.clone(),
    )]))));

    drop(funcv);
    drop(scope);

    assert!(
        weak_func.upgrade().is_none(),
        "作用域与函数值之间的环应能被释放"
    );
}

/// 赋值专用外层帧同样是弱引用，且父帧存活时仍然生效。
#[test]
fn assign_parent_is_weak_but_usable() {
    let module = Val::arc();
    module.set_raw("计数", Value::number(1.0));
    let frame = Val::arc();
    frame.set_assign_parent(Some(module.clone()));

    {
        let got = frame.assign_parent().expect("赋值外层帧应仍存活");
        assert!(Arc::ptr_eq(&got, &module));
    }

    let weak = Arc::downgrade(&module);
    drop(module);
    assert!(weak.upgrade().is_none());
    assert!(frame.assign_parent().is_none());
}

/// 自指父帧必须被忽略：变量查找沿父链递归，自指会无限递归直接打爆线程栈
/// （栈溢出不可捕获，进程直接 abort）。异步任务的帧挂在库模块上时，
/// `root()` 就是模块本身，执行器再把「所属库模块」设为父帧就会踩到这条。
#[test]
fn self_parent_is_ignored() {
    let v = Val::arc();
    v.set_raw("本帧", Value::Str("值".into()));
    v.set_parent(Some(v.clone()));

    assert!(!v.has_parent(), "自指父帧应在 set_parent 里被忽略");
    assert!(v.parent().is_none());
    // 走一次真实查找：修复前这里会沿自指父链无限递归。
    assert!(v.get_raw("不存在的键").is_none());
    assert!(matches!(v.get_raw("本帧"), Some(Value::Str(ref s)) if s == "值"));
}
