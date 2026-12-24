use nebula::{dic_run_script, NebulaDic};

fn run(src: &str) -> String {
    nebula::init();
    let src = src.strip_prefix('\n').unwrap_or(src);
    let d = NebulaDic::from_text("array_test.n", src);
    dic_run_script(&d)
}

#[test]
fn create_and_inspect() {
    let src = r#"
a:$数组全零 2 3$
b:$数组全一 2 2$
c:$数组填充 7 2 2$
s:$数组形状 %a%$
n:$数组维度 %a%$
k:$数组元素数 %a%$
%a%|%b%|%c%|%s%|%n%|%k%
"#;
    assert_eq!(
        run(src),
        "[[0,0,0],[0,0,0]]|[[1,1],[1,1]]|[[7,7],[7,7]]|[2,3]|2|6"
    );
}

#[test]
fn arange_linspace_eye_diag() {
    let src = r#"
a:$数组等差 0 5$
b:$数组等分 0 1 3$
e:$数组单位阵 2 3$
d:$数组对角 %a%$
t:$数组对角 %d%$
%a%|%b%|%e%|%d%|%t%
"#;
    assert_eq!(
        run(src),
        "[0,1,2,3,4]|[0,0.5,1]|[[1,0,0],[0,1,0]]|[[0,0,0,0,0],[0,1,0,0,0],[0,0,2,0,0],[0,0,0,3,0],[0,0,0,0,4]]|[0,1,2,3,4]"
    );
}

#[test]
fn elementwise_with_broadcast() {
    let src = r#"
a:[
1,2,3
]
b:[
[10],
[20]
]
s:$数组加 %a% %b%$
m:$数组乘 %a% 2$
q:$数组幂 %a% 2$
c:$数组大于 %a% 1$
%a%|%s%|%m%|%q%|%c%
"#;
    assert_eq!(
        run(src),
        "[1,2,3]|[[11,12,13],[21,22,23]]|[2,4,6]|[1,4,9]|[0,1,1]"
    );
}

#[test]
fn reductions_and_axes() {
    let src = r#"
a:[
[1,2,3],
[4,5,6]
]
s:$数组求和 %a%$
s0:$数组求和 %a% 0$
s1:$数组求和 %a% 1$
mean:$数组平均值 %a% 1$
mx:$数组最大值 %a% 0$
im:$数组最大值下标 %a% 1$
c:$数组累计和 %a% 1$
%a%|%s%|%s0%|%s1%|%mean%|%mx%|%im%|%c%
"#;
    assert_eq!(
        run(src),
        "[[1,2,3],[4,5,6]]|21|[5,7,9]|[6,15]|[2,5]|[4,5,6]|[2,2]|[[1,3,6],[4,9,15]]"
    );
}

#[test]
fn reshape_transpose_and_index() {
    let src = r#"
a:[
1,2,3,4,5,6
]
b:$数组变形 %a% 2 3$
c:$数组转置 %b%$
row:$数组取 %b% 0$
one:$数组取 %b% 1 2$
s:$数组切片 %a% 1 5 2$
r:$数组反转 %a%$
%a%|%b%|%c%|%row%|%one%|%s%|%r%
"#;
    assert_eq!(
        run(src),
        "[1,2,3,4,5,6]|[[1,2,3],[4,5,6]]|[[1,4],[2,5],[3,6]]|[1,2,3]|6|[2,4]|[6,5,4,3,2,1]"
    );
}

#[test]
fn concat_append_repeat_split_delete() {
    let src = r#"
a:[
1,2,3
]
b:$数组追加 %a% 4$
c:$数组拼接 %a% %b%$
d:$数组重复 %a% 2$
e:$数组拆分 %b% 2$
f:$数组删除 %a% 1$
%a%|%b%|%c%|%d%|%e%|%f%
"#;
    assert_eq!(
        run(src),
        "[1,2,3]|[1,2,3,4]|[1,2,3,1,2,3,4]|[1,1,2,2,3,3]|[[1,2],[3,4]]|[1,3]"
    );
}

#[test]
fn sort_unique_argsort_mask_where() {
    let src = r#"
a:[
3,1,2,1
]
m:[
1,0,1,0
]
s:$数组排序 %a%$
u:$数组唯一值 %a%$
i:$数组排序索引 %a%$
x:$数组掩码 %a% %m%$
w:$数组条件选择 %m% %a% 0$
f:$数组查找 %a% 2$
%a%|%s%|%u%|%i%|%x%|%w%|%f%
"#;
    assert_eq!(
        run(src),
        "[3,1,2,1]|[1,1,2,3]|[1,2,3]|[1,3,2,0]|[3,2]|[3,0,2,0]|2"
    );
}

#[test]
fn sort_descending_by_axis() {
    let src = r#"
a:[
3,1,2,1
]
m:[
[2,9],
[7,3]
]
s:$数组排序 %a% 0 true$
i:$数组排序索引 %a% 0 true$
t:$数组排序 %m% 1 true$
%a%|%s%|%i%|%t%
"#;
    assert_eq!(
        run(src),
        "[3,1,2,1]|[3,2,1,1]|[0,2,1,3]|[[9,2],[7,3]]"
    );
}

#[test]
fn sort_by_key_field_and_direction() {
    let src = r#"
数据:[{"n":"9","v":"a"},{"n":"10","v":"b"},{"n":"9","v":"c"}]
空:
升:$数组排序键 %数据% n$
降:$数组排序键 %数据% n true$
标:$数组排序键 [3,1,2] %空% false$
%升%|%降%|%标%
"#;
    assert_eq!(
        run(src),
        concat!(
            r#"[{"n":"9","v":"a"},{"n":"9","v":"c"},{"n":"10","v":"b"}]"#,
            "|",
            r#"[{"n":"10","v":"b"},{"n":"9","v":"a"},{"n":"9","v":"c"}]"#,
            "|[1,2,3]"
        )
    );
}

#[test]
fn linalg_det_inv_solve_dot() {
    let src = r#"
a:[
[1,2],
[3,4]
]
b:[
5,11
]
d:$数组行列式 %a%$
i:$数组逆矩阵 %a%$
it:$数组文本 %i% 6$
x:$数组解方程 %a% %b%$
p:$数组点积 %a% %b%$
t:$数组迹 %a%$
%a%|%d%|%it%|%x%|%p%|%t%
"#;
    assert_eq!(
        run(src),
        "[[1,2],[3,4]]|-2|[[-2,1],[1.5,-0.5]]|[1,2]|[27,59]|5"
    );
}

#[test]
fn stats_variance_median_quantile() {
    let src = r#"
a:[
[1,2],
[3,4]
]
v:$数组方差 %a%$
sd:$数组标准差 %a%$
m:$数组中位数 %a% 0$
q:$数组分位数 %a% 1 1$
r:$数组极差 %a%$
%a%|%v%|%sd%|%m%|%q%|%r%
"#;
    assert_eq!(
        run(src),
        "[[1,2],[3,4]]|1.25|1.118033988749895|[2,3]|[2,4]|3"
    );
}

#[test]
fn eigen_and_histogram() {
    let src = r#"
a:[
[2,1],
[1,2]
]
v:[
0,1,2,3,4
]
e:$数组特征值 %a%$
et:$数组文本 %e% 6$
h:$数组直方图 %v% 2$
%et%|%h%
"#;
    assert_eq!(run(src), r#"[1,3]|{"计数":[2,3],"边界":[0,2,4]}"#);
}

#[test]
fn random_shapes_and_text() {
    let src = r#"
a:$数组随机 2 3$
b:$数组随机正态 0 1 2 2$
c:$数组随机整数 0 10 3$
v:[
1.23456,2
]
sa:$数组形状 %a%$
sb:$数组形状 %b%$
sc:$数组形状 %c%$
t:$数组文本 %v% 2$
%sa%|%sb%|%sc%|%t%
"#;
    assert_eq!(run(src), "[2,3]|[2,2]|[3]|[1.23,2]");
}

#[test]
fn compound_dec_truncates_array_and_deletes_map_key() {
    let src = r#"
a:[0,1,2,3]
a-:2
b:@%a%
a-:5
n:10
n-:2
m:{"x":1,"y":2,"z":3}
m-:y
k:z
m-:%k%
t::[5,6,7,8]
t-:1
%a%|%b%|%n%|%m%|%t%
"#;
    assert_eq!(run(src), "[]|[0,1]|8|{\"x\":1}|[5,6,7]");
}

#[test]
fn compound_dec_negative_count_reports_error() {
    let src = r#"
a:[1,2]
try=错:
    a-:-1
结束
%a%|%错%
"#;
    let out = run(src);
    assert!(out.starts_with("[1,2]|"), "输出为 {out:?}");
    assert!(out.contains("数量不能为负：-1"), "输出为 {out:?}");
}
