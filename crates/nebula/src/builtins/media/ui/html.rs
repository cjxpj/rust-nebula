//! 网页端 HTML 渲染：完整文档 / 片段 / 头部与默认样式表。

use super::action::bridge_script;
use super::builder::{HtmlNode, HtmlState};

/// 转义 HTML 文本 / 属性（与 `HTML编码` 保持一致）。
pub(crate) fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            _ => out.push(c),
        }
    }
    out
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn render_simple(tag: &str, attrs: &[(String, String)]) -> String {
    let mut s = format!("<{}", tag);
    for (k, v) in attrs {
        s.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    s.push('>');
    s
}

/// 渲染组件树正文节点（不含脚本区域）。
fn render_nodes(st: &HtmlState) -> String {
    let mut sb = String::new();
    for (i, &id) in st.body.iter().enumerate() {
        if i > 0 {
            sb.push('\n');
        }
        render_html_node(&mut sb, st, id, "");
    }
    sb
}

/// 把所有需要注入的脚本合并输出到同一个 `<script>` 区域。
fn push_scripts(sb: &mut String, parts: &[String]) {
    if parts.is_empty() {
        return;
    }
    sb.push_str("  <script>\n");
    for (i, p) in parts.iter().enumerate() {
        sb.push_str(p);
        if !p.ends_with('\n') {
            sb.push('\n');
        }
        if i + 1 < parts.len() {
            sb.push_str(";\n");
        }
    }
    sb.push_str("  </script>\n");
}

/// 正文级脚本：实时时间 + 动作桥接。
fn body_scripts(st: &HtmlState) -> Vec<String> {
    let mut parts = Vec::new();
    if has_live_time(st) {
        parts.push(TIME_SCRIPT.to_string());
    }
    if !st.actions.is_empty() {
        parts.push(bridge_script().to_string());
    }
    parts
}

pub(crate) fn render_body(st: &HtmlState) -> String {
    let mut sb = render_nodes(st);
    push_scripts(&mut sb, &body_scripts(st));
    sb
}

/// 组件树里是否存在可实时刷新的 `设置实时时间` 节点。
fn has_live_time(st: &HtmlState) -> bool {
    st.nodes.iter().any(|n| live_time_template(n).is_some())
}

/// 组件节点的时间模板：格式由后端统一编译为「字面量 / 取值槽位下标」数组。
fn live_time_template(node: &HtmlNode) -> Option<String> {
    node.time_format
        .as_deref()
        .and_then(crate::builtins::time::live_time_template)
}

/// 网页端实时时间刷新脚本：不解析任何格式，只按后端下发的槽位数组拼接取值；含亚秒槽位时按动画帧刷新，否则每秒刷新。
const TIME_SCRIPT: &str = r#"(function(){
function p(n,w){n=''+n;while(n.length<w)n='0'+n;return n}
var W=['Sunday','Monday','Tuesday','Wednesday','Thursday','Friday','Saturday'];
var M=['January','February','March','April','May','June','July','August','September','October','November','December'];
function vals(d){
  var h=d.getHours(),ms=d.getMilliseconds();
  return [p(d.getFullYear(),4),p(d.getFullYear()%100,2),p(d.getMonth()+1,2),p(d.getDate(),2),d.getDate()<10?' '+d.getDate():''+d.getDate(),p(h,2),p(h%12||12,2),p(d.getMinutes(),2),p(d.getSeconds(),2),h<12?'AM':'PM',h<12?'am':'pm',W[d.getDay()].slice(0,3),W[d.getDay()],M[d.getMonth()].slice(0,3),M[d.getMonth()],p(Math.floor((Date.UTC(d.getFullYear(),d.getMonth(),d.getDate())-Date.UTC(d.getFullYear(),0,1))/864e5)+1,3),Math.floor(d.getTime()/1000),p(ms,3),''+ms*1000000,ms===0?'':'.'+p(ms,3)];
}
function tick(){
  var els=document.querySelectorAll('[data-nebula-time]'),d=new Date(),v=vals(d);
  for(var i=0;i<els.length;i++){
    var segs=JSON.parse(els[i].getAttribute('data-nebula-time')),out='';
    for(var j=0;j<segs.length;j++){out+=typeof segs[j]==='number'?v[segs[j]]:segs[j]}
    els[i].textContent=out;
  }
}
var els=document.querySelectorAll('[data-nebula-time]'),fast=false;
for(var i=0;i<els.length;i++){
  var segs=JSON.parse(els[i].getAttribute('data-nebula-time'));
  for(var j=0;j<segs.length;j++){if(segs[j]>=17)fast=true}
}
if(fast&&window.requestAnimationFrame){
  (function loop(){tick();requestAnimationFrame(loop)})();
}else{
  tick();
  setInterval(tick,1000);
}
})();
"#;

pub(crate) fn render_head(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("  <meta charset=\"UTF-8\">\n");
    let has_viewport = st.metas.iter().any(|m| {
        m.attrs
            .iter()
            .any(|(k, v)| k == "name" && v.eq_ignore_ascii_case("viewport"))
    });
    if !has_viewport {
        sb.push_str(
            "  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0, viewport-fit=cover\">\n",
        );
    }
    let has_icon = st
        .metas
        .iter()
        .any(|m| m.attrs.iter().any(|(k, v)| k == "rel" && v.eq_ignore_ascii_case("icon")));
    if !has_icon {
        sb.push_str("  <link rel=\"icon\" href=\"/favicon.ico\">\n");
    }
    if !st.title.is_empty() {
        sb.push_str(&format!("  <title>{}</title>\n", html_escape(&st.title)));
    }
    for meta in &st.metas {
        sb.push_str(&format!("  {}\n", render_simple(&meta.tag, &meta.attrs)));
    }
    sb.push_str("  <style>\n");
    sb.push_str(HTML_DEFAULT_STYLE);
    sb.push_str("\n  </style>\n");
    for s in &st.styles {
        sb.push_str(&format!("  <style>\n{}\n  </style>\n", s));
    }
    sb
}

pub(crate) fn render_full(st: &HtmlState) -> String {
    let mut sb = String::new();
    sb.push_str("<!DOCTYPE html>\n");
    sb.push_str(&format!("<html lang=\"{}\">\n", html_escape(&st.lang)));
    sb.push_str("<head>\n");
    sb.push_str(&render_head(st));
    sb.push_str("</head>\n");
    sb.push_str("<body");
    for (k, v) in &st.body_attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    sb.push_str(">\n");
    let body = render_nodes(st);
    if !body.is_empty() {
        sb.push_str(&body);
        sb.push('\n');
    }
    let mut scripts = body_scripts(st);
    scripts.extend(st.scripts.iter().cloned());
    if has_typewriter(st) {
        scripts.push(TYPE_SCRIPT.to_string());
    }
    push_scripts(&mut sb, &scripts);
    sb.push_str("</body>\n</html>");
    sb
}

/// 组件树里是否存在逐字加载动画。
fn has_typewriter(st: &HtmlState) -> bool {
    let is_type = |a: &Option<crate::builtins::ui::model::UiAnimation>| {
        a.as_ref()
            .is_some_and(|a| a.kind == super::model::AnimationKind::Typewriter)
    };
    if is_type(&st.body_animation) {
        return true;
    }
    st.nodes.iter().any(|n| is_type(&n.animation))
}

/// 网页端逐字加载脚本：把带 `.nebula-animate-type` 的元素文本拆成字符并依次显示。
const TYPE_SCRIPT: &str = r#"(function(){
var reduce=window.matchMedia&&window.matchMedia('(prefers-reduced-motion: reduce)').matches;
function splitChars(el){
  var walker=document.createTreeWalker(el,NodeFilter.SHOW_TEXT,null),nodes=[],n;
  while(n=walker.nextNode()){if(n.nodeValue&&n.nodeValue.length)nodes.push(n)}
  var spans=[];
  for(var i=0;i<nodes.length;i++){
    var node=nodes[i],arr=Array.from(node.nodeValue),frag=document.createDocumentFragment();
    for(var j=0;j<arr.length;j++){
      var s=document.createElement('span');
      s.className='nb-type-char';
      s.textContent=arr[j];
      frag.appendChild(s);
      spans.push(s);
    }
    node.parentNode.replaceChild(frag,node);
  }
  return spans;
}
function run(el){
  if(el.getAttribute('data-nb-type'))return;
  el.setAttribute('data-nb-type','1');
  if(reduce)return;
  var spans=splitChars(el);
  if(!spans.length)return;
  var delay=parseFloat(el.style.animationDelay||'0')*1000;
  if(!(delay>0))delay=0;
  for(var i=0;i<spans.length;i++)spans[i].style.visibility='hidden';
  var total=Math.max(650,spans.length*24),step=total/spans.length,start=null,shown=0;
  function frame(ts){
    if(start===null)start=ts;
    var elapsed=ts-start-delay;
    if(elapsed<0){requestAnimationFrame(frame);return}
    var count=Math.min(spans.length,Math.floor(elapsed/step)+1);
    for(;shown<count;shown++)spans[shown].style.visibility='visible';
    if(shown<spans.length)requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}
function scan(){
  var els=document.querySelectorAll('.nebula-animate-type');
  for(var i=0;i<els.length;i++){
    var el=els[i];
    if(el.parentElement&&el.parentElement.closest('.nebula-animate-type'))continue;
    run(el);
  }
}
if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',scan);
else scan();
})();
"#;

fn render_html_node(sb: &mut String, st: &HtmlState, id: usize, indent: &str) {
    let n = &st.nodes[id];
    if n.tag.is_empty() {
        sb.push_str(indent);
        sb.push_str(&n.text);
        return;
    }
    let tmpl = live_time_template(n);
    // 没有前缀文本的实时时间节点：自身就是时间元素；有前缀时时间渲染成追加在文本后的子元素。
    let standalone_live = tmpl.is_some() && n.text.is_empty();
    sb.push_str(indent);
    sb.push_str(&format!("<{}", n.tag));
    for (k, v) in &n.attrs {
        sb.push_str(&format!(" {}=\"{}\"", k, html_escape(v)));
    }
    if standalone_live {
        if let Some(t) = &tmpl {
            sb.push_str(&format!(" data-nebula-time=\"{}\"", html_escape(t)));
        }
    }
    sb.push('>');
    if is_void_tag(&n.tag) {
        return;
    }
    if standalone_live {
        if let Some(fmt) = n.time_format.as_deref() {
            sb.push_str(&html_escape(&crate::builtins::time::format_time_now(fmt)));
        }
    } else if !n.text.is_empty() {
        if n.raw {
            sb.push_str(&n.text);
        } else {
            sb.push_str(&html_escape(&n.text));
        }
    }
    if !standalone_live {
        if let Some(fmt) = n.time_format.as_deref() {
            let text = html_escape(&crate::builtins::time::format_time_now(fmt));
            match &tmpl {
                Some(t) => sb.push_str(&format!(
                    "<span data-nebula-time=\"{}\">{}</span>",
                    html_escape(t),
                    text
                )),
                None => sb.push_str(&text),
            }
        }
    }
    if !n.children.is_empty() {
        sb.push('\n');
        for &c in &n.children {
            render_html_node(sb, st, c, &format!("{}  ", indent));
            sb.push('\n');
        }
        sb.push_str(indent);
    }
    sb.push_str(&format!("</{}>", n.tag));
}

pub(crate) const HTML_DEFAULT_STYLE: &str = r##":root{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb;--nebula-radius:12px;--nebula-shadow:0 1px 2px rgba(16,24,40,.05),0 10px 30px -18px rgba(16,24,40,.35);--nebula-ring:0 0 0 3px rgba(79,70,229,.18);--nebula-hero-from:#4f46e5;--nebula-hero-to:#7c3aed;--nebula-badge-bg:rgba(79,70,229,.12);--nebula-badge-text:var(--nebula-primary)}
.nebula-theme-dark{--nebula-primary:#818cf8;--nebula-primary-dark:#6366f1;--nebula-bg:#0f172a;--nebula-surface:#1e293b;--nebula-text:#e2e8f0;--nebula-muted:#94a3b8;--nebula-border:#334155;--nebula-shadow:0 1px 2px rgba(0,0,0,.4),0 12px 32px -20px rgba(0,0,0,.8);--nebula-ring:0 0 0 3px rgba(129,140,248,.28);--nebula-hero-from:#4338ca;--nebula-hero-to:#6d28d9;--nebula-badge-bg:rgba(129,140,248,.16)}
.nebula-theme-light{--nebula-primary:#4f46e5;--nebula-primary-dark:#4338ca;--nebula-bg:#f5f6fa;--nebula-surface:#ffffff;--nebula-text:#1f2937;--nebula-muted:#6b7280;--nebula-border:#e5e7eb}
*{box-sizing:border-box}
html{-webkit-text-size-adjust:100%;text-size-adjust:100%}
html,body{margin:0;padding:0}
body{min-height:100vh;min-height:100dvh;background:var(--nebula-bg);color:var(--nebula-text);font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif;font-size:15px;line-height:1.7;-webkit-font-smoothing:antialiased;overflow-wrap:break-word}
h1,h2,h3,h4,h5,h6{margin:0 0 12px;font-weight:700;line-height:1.3;letter-spacing:-.01em}
h1{font-size:32px}h2{font-size:26px}h3{font-size:21px}h4{font-size:18px}h5{font-size:16px}h6{font-size:14px;color:var(--nebula-muted)}
p{margin:0 0 12px}
a{color:var(--nebula-primary);text-decoration:none;transition:color .15s ease}
a:hover{text-decoration:underline}
small{color:var(--nebula-muted)}
ul,ol{margin:0 0 12px;padding-left:22px}
li{margin:4px 0}
hr{margin:20px 0;border:0;border-top:1px solid var(--nebula-border)}
img{max-width:100%;height:auto;border-radius:10px}
video,canvas{max-width:100%;height:auto}
pre{max-width:100%;overflow-x:auto}
input,select,textarea{width:100%;padding:10px 12px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font:inherit;font-size:14px;transition:border-color .15s ease,box-shadow .15s ease}
input:focus,select:focus,textarea:focus{outline:none;border-color:var(--nebula-primary);box-shadow:var(--nebula-ring)}
.nebula-page{min-height:100vh;display:flex;flex-direction:column}
.nebula-header{flex:0 0 auto;padding:16px 0;border-bottom:1px solid var(--nebula-border)}
.nebula-footer{flex:0 0 auto;padding:20px 0;border-top:1px solid var(--nebula-border);color:var(--nebula-muted);font-size:13px}
.nebula-main{flex:1 1 auto;width:100%}
.nebula-container{width:100%;max-width:1080px;margin:0 auto;padding:32px 20px}
.nebula-section{margin:20px 0}
.nebula-nav{display:flex;flex-wrap:wrap;gap:8px 18px;align-items:center}
.nebula-nav a{color:inherit;font-weight:600;font-size:14px}
.nebula-nav a:hover{color:var(--nebula-primary);text-decoration:none}
.nebula-aside{flex:0 0 auto;width:240px}
.nebula-row{display:flex;flex-wrap:wrap;gap:12px;align-items:center}
.nebula-row>*{min-width:0}
.nebula-col{display:flex;flex-direction:column;gap:12px}
.nebula-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:16px}
.nebula-align-center{text-align:center;justify-content:center}
.nebula-align-center .nebula-lead{margin-left:auto;margin-right:auto}
.nebula-space-between{justify-content:space-between}
.nebula-col.nebula-align-center,.nebula-form.nebula-align-center,.nebula-page.nebula-align-center,.nebula-fullscreen.nebula-align-center{align-items:center}
.nebula-grid.nebula-align-center{grid-template-columns:repeat(auto-fit,minmax(240px,320px));justify-content:center;padding:0 24px;margin-top:32px}
@keyframes nebula-fade{from{opacity:0}to{opacity:1}}
@keyframes nebula-up{from{opacity:0;transform:translateY(18px)}to{opacity:1;transform:none}}
@keyframes nebula-zoom{from{opacity:0;transform:scale(.96)}to{opacity:1;transform:none}}
@keyframes nebula-gradient{0%{background-position:0% 50%}50%{background-position:100% 50%}100%{background-position:0% 50%}}
.nebula-animate{animation-duration:.65s;animation-timing-function:cubic-bezier(.2,.7,.2,1);animation-fill-mode:backwards}
.nebula-animate-fade{animation-name:nebula-fade}
.nebula-animate-up{animation-name:nebula-up}
.nebula-animate-zoom{animation-name:nebula-zoom}
.nebula-animate-type{animation:none}
.nebula-animate-gradient,.nebula-animate-gradient *{background:linear-gradient(90deg,var(--nebula-primary),var(--nebula-hero-to),#67e8f9,var(--nebula-hero-to),var(--nebula-primary));background-size:200% 100%;-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent;animation:nebula-gradient 3s linear infinite}
.nebula-animate-gradient *{animation-delay:inherit}
.nebula-hero .nebula-animate-gradient,.nebula-hero .nebula-animate-gradient *{background:linear-gradient(90deg,#fff,#c7d2fe,#67e8f9,#c7d2fe,#fff);background-size:200% 100%;-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent}
@media (prefers-reduced-motion:reduce){.nebula-animate{animation:none}}
.nebula-card{padding:20px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-card.nebula-flat{border:0;border-radius:0;box-shadow:none}
.nebula-form{display:flex;flex-direction:column;gap:14px;max-width:420px}
.nebula-fullscreen{width:100%;min-height:100vh;display:flex;flex-direction:column;padding:48px 20px}
.nebula-center{width:100%;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:16px;padding:48px 20px;text-align:center}
.nebula-center-card{width:100%;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:32px 20px}
.nebula-page,.nebula-fullscreen,.nebula-center,.nebula-center-card{min-height:100dvh}
.nebula-center-card>*{width:100%;max-width:420px;padding:32px;border:1px solid var(--nebula-border);border-radius:var(--nebula-radius);background:var(--nebula-surface);box-shadow:var(--nebula-shadow)}
.nebula-btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;padding:9px 18px;border:1px solid var(--nebula-border);border-radius:10px;background:var(--nebula-surface);color:var(--nebula-text);font-size:14px;font-weight:600;line-height:1.4;text-decoration:none;cursor:pointer;transition:transform .15s ease,box-shadow .15s ease,background .15s ease,border-color .15s ease}
.nebula-btn:hover{transform:translateY(-1px);box-shadow:var(--nebula-shadow);text-decoration:none}
.nebula-btn:active{transform:translateY(0)}
.nebula-btn:focus-visible{outline:none;box-shadow:var(--nebula-ring)}
.nebula-btn-primary{background:var(--nebula-primary);border-color:var(--nebula-primary);color:#fff}
.nebula-btn-primary:hover{background:var(--nebula-primary-dark);border-color:var(--nebula-primary-dark)}
.nebula-btn-secondary{background:var(--nebula-muted);border-color:var(--nebula-muted);color:#fff}
.nebula-btn-success{background:#10b981;border-color:#10b981;color:#fff}
.nebula-btn-warning{background:#f59e0b;border-color:#f59e0b;color:#fff}
.nebula-btn-danger{background:#ef4444;border-color:#ef4444;color:#fff}
.nebula-btn-ghost{background:transparent;border-color:var(--nebula-border);color:inherit}
.nebula-brand{font-size:17px;font-weight:800;letter-spacing:-.02em;margin:0}
.nebula-hero{background:linear-gradient(135deg,var(--nebula-hero-from),var(--nebula-hero-to));border:0;border-radius:18px;padding:44px 36px;box-shadow:var(--nebula-shadow);color:#fff}
.nebula-hero h1,.nebula-hero h2,.nebula-hero h3,.nebula-hero h4,.nebula-hero h5,.nebula-hero h6{color:#fff}
.nebula-hero h1{font-size:34px;margin:0 0 12px}
.nebula-hero .nebula-badge{background:rgba(255,255,255,.18);color:#fff}
.nebula-hero .nebula-lead{color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-primary{background:#fff;border-color:#fff;color:var(--nebula-hero-from)}
.nebula-hero .nebula-btn-primary:hover{background:rgba(255,255,255,.88);border-color:rgba(255,255,255,.88)}
.nebula-hero .nebula-btn-ghost{border-color:rgba(255,255,255,.55);color:#fff}
.nebula-card>.nebula-btn{margin:6px 10px 0 0}
.nebula-badge{display:inline-block;padding:4px 12px;border-radius:999px;background:var(--nebula-badge-bg);color:var(--nebula-badge-text);font-size:13px;font-weight:600;margin:0 0 16px}
.nebula-lead{max-width:620px;font-size:17px;color:var(--nebula-muted);margin:0 0 18px}
.nebula-icon{font-size:24px;line-height:1;margin:0 0 8px}
.nebula-muted{color:var(--nebula-muted);font-size:14px;margin:0}
.nebula-hover{transition:transform .18s ease,box-shadow .18s ease}
.nebula-hover:hover{transform:translateY(-4px);box-shadow:var(--nebula-shadow)}
.nebula-actions{display:flex;flex-wrap:wrap;align-items:center;gap:10px;margin:6px 0 0}
.nebula-textarea{min-height:80px;font-family:ui-monospace,SFMono-Regular,Consolas,monospace;line-height:1.5;resize:vertical}
.nebula-table{width:100%;border-collapse:collapse;font-size:13px;margin:8px 0}
.nebula-table thead th{padding:8px 12px;text-align:left;font-weight:600;color:var(--nebula-muted);background:var(--nebula-surface);border-bottom:1px solid var(--nebula-border)}
.nebula-table tbody td{padding:8px 12px;border-bottom:1px solid var(--nebula-border)}
.nebula-table td.nebula-null{color:var(--nebula-muted);font-style:italic}
.nebula-tabs{display:flex;flex-wrap:wrap;gap:6px;margin:6px 0}
.nebula-tab{padding:8px 16px;border:1px solid var(--nebula-border);border-radius:8px;background:var(--nebula-surface);color:var(--nebula-muted);font:inherit;font-size:13px;font-weight:600;line-height:1.4;cursor:pointer}
.nebula-tab-active{border-color:var(--nebula-primary);color:var(--nebula-text);box-shadow:var(--nebula-ring)}
.nebula-options{display:flex;flex-direction:column;gap:4px;margin:6px 0}
.nebula-option{padding:8px 12px;border:1px solid transparent;border-radius:8px;background:transparent;color:var(--nebula-text);font:inherit;font-size:14px;line-height:1.4;text-align:left;cursor:pointer}
.nebula-option:hover{background:var(--nebula-surface)}
.nebula-option-active,.nebula-option-active:hover{background:var(--nebula-primary);color:#fff}
.nebula-checkbox{display:inline-flex;align-items:center;gap:8px;margin:6px 0;font-size:14px;cursor:pointer;color:var(--nebula-text)}
.nebula-checkbox input{width:16px;height:16px;margin:0;padding:0;accent-color:var(--nebula-primary)}
.nebula-select{width:auto;min-width:140px}
.nebula-progress{width:100%;height:12px;border-radius:999px;background:var(--nebula-border);overflow:hidden;margin:6px 0}
.nebula-progress-bar{height:100%;background:var(--nebula-primary);border-radius:999px;transition:width .2s ease}
@media (max-width:768px){html,body{max-width:100%;overflow-x:hidden}body{font-size:15px}h1{font-size:28px}h2{font-size:23px}h3{font-size:19px}h4{font-size:17px}.nebula-container{padding:20px 16px}.nebula-header{padding:12px 0}.nebula-footer{padding:16px 0}.nebula-aside{width:100%!important}.nebula-row{flex-direction:column;align-items:stretch}.nebula-header .nebula-row,.nebula-row.nebula-space-between{flex-direction:row;align-items:center}.nebula-row>*{min-width:0}.nebula-row [style*="min-height:0"]{flex-basis:auto!important;min-height:auto!important}[style*="width:"][style*="flex:0 0 auto"]{width:100%!important;max-width:100%}.nebula-center,.nebula-fullscreen,.nebula-center-card{padding:32px 16px;padding-left:max(16px,env(safe-area-inset-left));padding-right:max(16px,env(safe-area-inset-right))}.nebula-center-card>*{padding:24px 20px}.nebula-hero{padding:28px 20px}.nebula-hero h1{font-size:28px}.nebula-card{padding:16px}.nebula-grid{gap:12px;grid-template-columns:repeat(auto-fill,minmax(min(240px,100%),1fr))}.nebula-grid.nebula-align-center{grid-template-columns:1fr;padding:0 16px;margin-top:20px}.nebula-form{max-width:100%}.nebula-btn{padding:11px 18px;min-height:44px}.nebula-tab{padding:9px 14px}.nebula-option{padding:10px 12px}.nebula-select{width:100%;min-width:0}.nebula-checkbox{padding:6px 0}input,select,textarea{font-size:16px}.nebula-table{display:block;max-width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch;white-space:nowrap}}
"##;
