use super::*;
use crate::runtime::core::inputs::Args;
use crate::runtime::core::value::DicVal;

/// 构造带 argc 个字符串参数的入参（list[0] 为函数名占位）。
fn inputs_with(argc: usize) -> DicInputs {
    let mut list = vec!["测试函数".to_string()];
    for i in 0..argc {
        list.push(format!("a{}", i + 1));
    }
    DicInputs::new(
        Arc::new(BuildValue::new()),
        DicVal::new(),
        Args::from_strings(list),
        SingleValue::arc(),
    )
}

/// 返回一个记录「实际收到的参数个数与内容」的注入函数。
fn recorder(seen: Arc<Mutex<(usize, String)>>) -> NasFunc {
    Arc::new(move |d: &mut DicInputs| {
        *seen.lock().unwrap() = (d.len(), d.inputs.string_after(1));
        Ok(Value::Str(String::new()))
    })
}

#[test]
fn inject_l_caps_at_max_number() {
    let f = InjectableFunc::new(4, false, recorder(Arc::new(Mutex::new((0, String::new())))));
    let mut d3 = inputs_with(3);
    assert!(f.clone().into_nas()(&mut d3).is_ok(), "3 个参数应通过");
    let mut d4 = inputs_with(4);
    assert!(f.clone().into_nas()(&mut d4).is_ok(), "4 个参数应通过");
    let mut d2 = inputs_with(2);
    assert!(
        f.clone().into_nas()(&mut d2).is_ok(),
        "2 个参数不足上限应放行"
    );
    let mut d5 = inputs_with(5);
    let err = f.into_nas()(&mut d5).unwrap_err();
    assert!(
        err.message.contains("参数数量错误(需要4，实际5)"),
        "got {}",
        err.message
    );
}

#[test]
fn inject_l_dotdot_has_no_upper_bound() {
    let seen = Arc::new(Mutex::new((0usize, String::new())));
    let f = InjectableFunc::new(1, true, recorder(seen.clone()));
    let mut d3 = inputs_with(3);
    assert!(f.into_nas()(&mut d3).is_ok());
    let (n, joined) = seen.lock().unwrap().clone();
    assert_eq!(n, 3, "应原样收到 3 个参数");
    assert_eq!(joined, "a1 a2 a3", "剩余参数应完整拆分传入");

    let mut d0 = inputs_with(0);
    assert!(
        InjectableFunc::new(1, true, recorder(seen.clone())).into_nas()(&mut d0).is_ok(),
        "无上限规则不应拦截 0 参数调用"
    );
}

#[test]
fn inject_unlimited_ignores_l() {
    let seen = Arc::new(Mutex::new((0usize, String::new())));
    let f = InjectableFunc::new(1, true, recorder(seen.clone()));
    let mut d5 = inputs_with(5);
    assert!(f.into_nas()(&mut d5).is_ok(), "无上限时不应按 l 拦截");
    assert_eq!(seen.lock().unwrap().0, 5);
}

#[test]
fn inject_l_exact_number_is_upper_bound() {
    let f = InjectableFunc::new(3, false, recorder(Arc::new(Mutex::new((0, String::new())))));
    let mut d3 = inputs_with(3);
    assert!(f.clone().into_nas()(&mut d3).is_ok());
    let mut d2 = inputs_with(2);
    assert!(f.clone().into_nas()(&mut d2).is_ok(), "不足上限应放行");
    let mut d4 = inputs_with(4);
    assert!(f.into_nas()(&mut d4).is_err(), "超出上限应报错");
}

#[test]
fn inject_default_l_from_nasfunc_keeps_old_behavior() {
    let f: InjectableFunc = recorder(Arc::new(Mutex::new((0, String::new())))).into();
    for argc in [0usize, 1, 3, 9] {
        let mut d = inputs_with(argc);
        assert!(f.clone().into_nas()(&mut d).is_ok(), "argc={} 应放行", argc);
    }
}
