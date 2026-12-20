use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use nebula::NebulaDic;

static SERIAL: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nebula-game-engine-{tag}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 云库源码目录：可用 NEBULA_CLOUD_LIBS_DIR 覆盖，未检出云库时返回 None（测试跳过）。
fn cloud_game_lib() -> Option<PathBuf> {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cloud = std::env::var("NEBULA_CLOUD_LIBS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo.join("cloud-pkg"));
    let src = cloud.join("2D游戏引擎");
    src.is_dir().then_some(src)
}

fn copy_game_lib(app: &PathBuf, src: &PathBuf) {
    let dst = app.join("pkg").join("2D游戏引擎");
    fs::create_dir_all(&dst).unwrap();
    fs::copy(src.join("main.n"), dst.join("main.n")).unwrap();
    fs::copy(src.join("nebula.ini"), dst.join("nebula.ini")).unwrap();
}

fn run_app_in(app: &PathBuf, rel: &str, script: &str) -> String {
    let path = app.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, script).unwrap();
    nebula::init();
    nebula::layout::set_app_dir_force(&app.to_string_lossy());
    nebula::layout::set_program_dir(&app.to_string_lossy());
    let dic = NebulaDic::from_file(&path.to_string_lossy()).expect("加载游戏脚本失败");
    nebula::dic_run(&dic, "main")
}

fn run_app(app: &PathBuf, script: &str) -> String {
    run_app_in(app, "game_test.n", script)
}

#[test]
fn game_engine_container_collision_and_color_events() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = cloud_game_lib() else {
        eprintln!("跳过：未找到 cloud-pkg/2D游戏引擎");
        return;
    };
    let app = temp_dir("events");
    copy_game_lib(&app, &src);
    let script = "$引入 2D游戏引擎$\n\n[f]main\n\
$2D游戏引擎.创建 400 300 测试$\n\
$2D游戏引擎.设置背景 黑色$\n\
$2D游戏引擎.创建墙 地面 0 260 400 40 绿色$\n\
$2D游戏引擎.创建角色 玩家 100 100 40 40 红色$\n\
$2D游戏引擎.创建角色 目标 200 100 40 40 蓝色$\n\
$2D游戏引擎.监听 玩家 触碰墙 地面 %函数@进墙%$\n\
$2D游戏引擎.监听 玩家 触碰墙 地面 离开 %函数@离墙%$\n\
$2D游戏引擎.监听 玩家 触碰颜色 绿色 %函数@碰绿%$\n\
$2D游戏引擎.监听 玩家 触碰角色 目标 持续 %函数@接触中%$\n\
$2D游戏引擎.设置速度 玩家 0 120$\n\
循环:i=20\n\
    $2D游戏引擎.单步 0.05$\n\
结束\n\
位置:$2D游戏引擎.位置 玩家$\n\
[位置=%位置%]\n\
进墙:$2D游戏引擎.取数据 进墙数$\n\
[进墙=%进墙%]\n\
离墙:$2D游戏引擎.取数据 离墙数$\n\
[初始离墙=%离墙%]\n\
碰绿:$2D游戏引擎.取数据 碰绿数$\n\
[碰绿=%碰绿%]\n\
$2D游戏引擎.设置位置 玩家 200 100$\n\
$2D游戏引擎.单步 0.05$\n\
$2D游戏引擎.单步 0.05$\n\
持续:$2D游戏引擎.取数据 持续数$\n\
[持续=%持续%]\n\
$2D游戏引擎.设置速度 玩家 0 0$\n\
$2D游戏引擎.设置位置 玩家 100 100$\n\
$2D游戏引擎.单步 0.05$\n\
离墙:$2D游戏引擎.取数据 离墙数$\n\
[离开后离墙=%离墙%]\n\
$2D游戏引擎.设置文字 分数 得分 10 10 20 白色$\n\
$2D游戏引擎.单步 0.05$\n\
$2D游戏引擎.删除容器 玩家$\n\
$2D游戏引擎.单步 0.05$\n\
[完成]\n\n\
[f]进墙\n$2D游戏引擎.增加数据 进墙数 1$\n\n\
[f]离墙\n$2D游戏引擎.增加数据 离墙数 1$\n\n\
[f]碰绿\n$2D游戏引擎.增加数据 碰绿数 1$\n\n\
[f]接触中\n$2D游戏引擎.增加数据 持续数 1$\n";
    let out = run_app(&app, script);
    assert!(out.contains("[位置=100,220]"), "{out}");
    assert!(out.contains("[进墙=1]"), "{out}");
    assert!(out.contains("[初始离墙=]"), "{out}");
    assert!(out.contains("[碰绿=1]"), "{out}");
    assert!(out.contains("[持续=2]"), "{out}");
    assert!(out.contains("[离开后离墙=1]"), "{out}");
    assert!(out.contains("[完成]"), "{out}");
    let _ = fs::remove_dir_all(&app);
}

#[test]
fn snake_example_plays_headlessly() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = cloud_game_lib() else {
        eprintln!("跳过：未找到 cloud-pkg/2D游戏引擎");
        return;
    };
    let app = temp_dir("snake");
    copy_game_lib(&app, &src);
    let example = src.join("示例").join("贪吃蛇.n");
    let source = fs::read_to_string(&example).unwrap();
    let steps = r#"$按右$
$2D游戏引擎.放到格子 食物 10 11$
$2D游戏引擎.单步 0.05$"
$2D游戏引擎.单步 0.05$
$2D游戏引擎.单步 0.05$
得分1:$2D游戏引擎.取数据 得分$
[得分1=%得分1%]
长度1:$2D游戏引擎.取数据 长度$
[长度1=%长度1%]
位1:$2D游戏引擎.位置 蛇头$
[位1=%位1%]
$切换暂停$
态1:$2D游戏引擎.取数据 状态$
[态1=%态1%]
$2D游戏引擎.单步 0.1$
$2D游戏引擎.单步 0.1$
位2:$2D游戏引擎.位置 蛇头$
[位2=%位2%]
$切换暂停$
$2D游戏引擎.单步 0.1$
$2D游戏引擎.单步 0.1$
位3:$2D游戏引擎.位置 蛇头$
[位3=%位3%]
$重新开始$
得分2:$2D游戏引擎.取数据 得分$
[得分2=%得分2%]
最高2:$2D游戏引擎.取数据 最高$
[最高2=%最高2%]
位4:$2D游戏引擎.位置 蛇头$
[位4=%位4%]
态R:$2D游戏引擎.取数据 状态$
[态R=%态R%]
$按右$
循环:k=13
    $2D游戏引擎.单步 0.15$
结束
态2:$2D游戏引擎.取数据 状态$
[态2=%态2%]
位5:$2D游戏引擎.位置 蛇头$
[位5=%位5%]
$重新开始$
$2D游戏引擎.放到格子 食物 1 1$
$按左$
$2D游戏引擎.单步 0.15$
位前:$2D游戏引擎.位置 蛇头$
[位前=%位前%]
$按右$
$按左$
$2D游戏引擎.单步 0.15$
位6:$2D游戏引擎.位置 蛇头$
[位6=%位6%]
$2D游戏引擎.放到格子 食物 11 11$
$2D游戏引擎.单步 0.15$
$2D游戏引擎.放到格子 食物 12 11$
$2D游戏引擎.单步 0.15$
$2D游戏引擎.放到格子 食物 13 11$
$2D游戏引擎.单步 0.15$
长3:$2D游戏引擎.取数据 长度$
[长3=%长3%]
$按下$
$2D游戏引擎.单步 0.15$
$按左$
$2D游戏引擎.单步 0.15$
$按上$
$2D游戏引擎.单步 0.15$
态3:$2D游戏引擎.取数据 状态$
[态3=%态3%]
位7:$2D游戏引擎.位置 蛇头$
[位7=%位7%]
"#;
    let map_file = example.parent().unwrap().join("地图.txt");
    let map_dst = app
        .join("pkg")
        .join("2D游戏引擎")
        .join("示例")
        .join("地图.txt");
    fs::create_dir_all(map_dst.parent().unwrap()).unwrap();
    fs::copy(&map_file, &map_dst).unwrap();
    let script = source.replace("$2D游戏引擎.运行$", steps);
    let out = run_app_in(&app, "pkg/2D游戏引擎/示例/game_test.n", &script);
    assert!(out.contains("[得分1=10]"), "{out}");
    assert!(out.contains("[长度1=3]"), "{out}");
    assert!(out.contains("[位1=253,357]"), "{out}");
    assert!(out.contains("[态1=暂停]"), "{out}");
    assert!(out.contains("[位2=253,357]"), "{out}");
    assert!(out.contains("[位3=277,357]"), "{out}");
    assert!(out.contains("[得分2=0]"), "{out}");
    assert!(out.contains("[最高2=10]"), "{out}");
    assert!(out.contains("[位4=229,357]"), "{out}");
    assert!(out.contains("[态R=准备]"), "{out}");
    assert!(out.contains("[态2=结束]"), "{out}");
    assert!(out.contains("[位5=493,357]"), "{out}");
    assert!(out.contains("[位前=229,357]"), "{out}");
    assert!(out.contains("[位6=253,357]"), "{out}");
    assert!(out.contains("[长3=5]"), "{out}");
    assert!(out.contains("[态3=结束]"), "{out}");
    assert!(out.contains("[位7=301,357]"), "{out}");
    let _ = fs::remove_dir_all(&app);
}

#[test]
fn game_engine_map_merges_walls_and_places_by_grid() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = cloud_game_lib() else {
        eprintln!("跳过：未找到 cloud-pkg/2D游戏引擎");
        return;
    };
    let app = temp_dir("map");
    copy_game_lib(&app, &src);
    let script = r####"$引入 2D游戏引擎$

[f]main
$2D游戏引擎.创建地图 地图测试 "###|#.#|###" 24 #0B1020 #334155 0 0$
尺寸:$2D游戏引擎.地图尺寸$
[尺寸=%尺寸%]
格:$2D游戏引擎.格子大小$
[格=%格%]
墙1:$2D游戏引擎.位置 地图墙1$
[墙1=%墙1%]
墙2:$2D游戏引擎.位置 地图墙2$
[墙2=%墙2%]
墙3:$2D游戏引擎.位置 地图墙3$
[墙3=%墙3%]
墙4:$2D游戏引擎.位置 地图墙4$
[墙4=%墙4%]
墙4大:$2D游戏引擎.尺寸 地图墙4$
[墙4大=%墙4大%]
$2D游戏引擎.创建角色 玩家 0 0 22 22 #22C55E$
$2D游戏引擎.放到格子 玩家 1 1$
位:$2D游戏引擎.位置 玩家$
[位=%位%]
格位:$2D游戏引擎.取格子 玩家$
[格位=%格位%]
$2D游戏引擎.设置地图 "#.#|.#." 16 #FF0000$
尺寸2:$2D游戏引擎.地图尺寸$
[尺寸2=%尺寸2%]
try=错:
    $2D游戏引擎.取类型 地图墙4$
结束
[旧墙已删=%错.信息%]
$2D游戏引擎.创建地图 一键 "###|#.#|###" 24 #0B1020 #334155 20 10$
尺寸3:$2D游戏引擎.地图尺寸$
[尺寸3=%尺寸3%]
窗:$2D游戏引擎.窗口尺寸$
[窗=%窗%]
$2D游戏引擎.创建角色 玩家 0 0 22 22 #22C55E$
$2D游戏引擎.放到格子 玩家 1 1$
位2:$2D游戏引擎.位置 玩家$
[位2=%位2%]
"####;
    let out = run_app(&app, script);
    assert!(out.contains("[尺寸=3,3]"), "{out}");
    assert!(out.contains("[格=24]"), "{out}");
    assert!(out.contains("[墙1=0,0]"), "{out}");
    assert!(out.contains("[墙2=0,24]"), "{out}");
    assert!(out.contains("[墙3=48,24]"), "{out}");
    assert!(out.contains("[墙4=0,48]"), "{out}");
    assert!(out.contains("[墙4大=72,24]"), "{out}");
    assert!(out.contains("[位=25,25]"), "{out}");
    assert!(out.contains("[格位=1,1]"), "{out}");
    assert!(out.contains("[尺寸2=3,2]"), "{out}");
    assert!(out.contains("容器不存在：地图墙4"), "{out}");
    assert!(out.contains("[尺寸3=3,3]"), "{out}");
    assert!(out.contains("[窗=92,112]"), "{out}");
    assert!(out.contains("[位2=35,55]"), "{out}");
    let _ = fs::remove_dir_all(&app);
}

#[test]
fn game_engine_validates_unique_names_and_types() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = cloud_game_lib() else {
        eprintln!("跳过：未找到 cloud-pkg/2D游戏引擎");
        return;
    };
    let app = temp_dir("errors");
    copy_game_lib(&app, &src);
    let script = r#"$引入 2D游戏引擎$

[f]main
$2D游戏引擎.创建 200 150 测试$
$2D游戏引擎.创建容器 玩家 角色 0 0 10 10 红色$
try=错:
    $2D游戏引擎.创建容器 玩家 墙 0 0 10 10 红色$
结束
[重名=%错.信息%]
try=错2:
    $2D游戏引擎.创建容器 甲 石头 0 0 10 10 红色$
结束
[类型=%错2.信息%]
挑:$2D游戏引擎.取类型 玩家$
[类型值=%挑%]
"#;
    let out = run_app(&app, script);
    assert!(out.contains("容器名字已存在：玩家"), "{out}");
    assert!(out.contains("容器类型只能是 墙 或 角色"), "{out}");
    assert!(out.contains("[类型值=角色]"), "{out}");
    let _ = fs::remove_dir_all(&app);
}
