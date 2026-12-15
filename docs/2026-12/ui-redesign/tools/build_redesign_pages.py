#!/usr/bin/env python3
"""Generate the complete Yinhe Studio all-page HTML gallery (42 screens, dark/light)."""
from pathlib import Path
import subprocess, json, html as H

ROOT = Path(__file__).resolve().parents[1]
PAGES = ROOT / "redesign" / "pages"
SCREENS = ROOT / "redesign" / "screens"
CHROME_HOME = Path.home() / "Library/Caches/ms-playwright"
cands = list(CHROME_HOME.glob("chromium_headless_shell-*/chrome-headless-shell-mac-*/chrome-headless-shell"))
CHROME = cands[0] if cands else None

def page(name, title, w, h, body, extra_css=""):
    PAGES.mkdir(parents=True, exist_ok=True)
    doc = f'''<!doctype html>
<html lang="zh-CN" data-theme="dark">
<meta charset="utf-8">
<title>{H.escape(title)} — Yinhe Studio</title>
<link rel="stylesheet" href="../redesign.css">
<script>document.documentElement.dataset.theme = new URLSearchParams(location.search).get('theme') || 'dark';</script>
<style>
html,body{{width:{w}px;height:{h}px;}}
{extra_css}
</style>
<body>
<div class="window">
{body}
</div>
</body></html>'''
    (PAGES / f"{name}.html").write_text(doc)
    return (name, title, w, h)

def dialog_shell(title, inner, footer, left_title=False, w=420, h=300, extra_css=""):
    tb_cls = "titlebar left" if left_title else "titlebar"
    close = '<span class="icon close-btn">&#xe5cd;</span>' if left_title else ""
    return f'''  <div class="{tb_cls}">{H.escape(title)}{close}</div>
  {inner}
  <div class="dialog-footer">{footer}</div>'''

def btn(label, kind="ghost", extra=""):
    return f'<button class="btn {kind}" {extra}>{label}</button>'

def icon(cp, cls="", size=18):
    return f'<span class="icon {cls}" style="font-size:{size}px">&#x{cp};</span>'

def combo(label, w="100%"):
    return f'<div class="combo" style="width:{w}"><span>{label}</span>{icon("e5d7","chev",18)}</div>'

def input_box(val, w="100%"):
    return f'<div class="input" style="width:{w}">{H.escape(str(val))}</div>'

def switch(on=False):
    return f'<div class="switch {"on" if on else ""}"></div>'

def disabled_btn(label, kind="primary"):
    return f'<button class="btn {kind}" style="opacity:.45">{label}</button>'

def settings_nav(active):
    groups = [("外观",[(0,"主题","e40a"),(1,"外观","e871")]),("语言",[(2,"语言","ea07")]),("声音",[(3,"音频","e32d"),(8,"音色库","e030")]),("MIDI",[(4,"MIDI 导出","f090")]),("编辑",[(5,"编辑","f097"),(6,"快捷键","e312")]),("系统",[(7,"保存","e161"),(9,"文件","e2c8"),(10,"恢复","e8b8")])]
    out = []
    for gname, items in groups:
        out.append(f'<div class="nav-group"><div class="nav-title">{gname}</div>')
        for idx, label, cp in items:
            out.append(f'<div class="nav-item {"active" if idx==active else ""}" style="height:27px"><span class="icon" style="font-size:16px">&#x{cp};</span>{label}</div>')
        out.append('</div>')
    return f'''    <aside class="sidebar" style="width:176px;flex-basis:176px;padding:8px 10px 6px">
      <div class="search"><span class="icon">&#xef7a;</span><span>搜索设置</span><span style="margin-left:auto" class="kbd">⌘K</span></div>
      {"".join(out)}
    </aside>'''

def settings_page(tab, title, subtitle, content, active, w=840, h=620):
    body = f'''  <div class="titlebar">设置</div>
  <div class="settings-layout">
{settings_nav(active)}
    <main class="settings-content">
      <header class="page-header" style="margin-bottom:14px">
        <div><div class="h1">{title}</div><div class="caption">{subtitle}</div></div>
      </header>
      {content}
    </main>
  </div>'''
    return page(f"Settings-{tab}", f"设置 · {title}", w, h, body)

def setting_group(rows):
    return '<div class="set-group">' + "".join(
        f'<div class="set-row"><div class="copy"><div class="title">{t}</div><div class="hint">{hint}</div></div><div class="control">{ctrl}</div></div>'
        for t, hint, ctrl in rows) + '</div>'

def action_button(label, cp=None, tone=""):
    ic = icon(cp, "", 16) if cp else ""
    return f'<button class="btn small {tone}">{ic}{label}</button>'

# ---------- Settings 11 ----------
def build_settings():
    out = []
    # existing hero page Theme (index 0) handled separately
    # 1 appearance
    content = setting_group([
        ("界面缩放", "调整整个界面的缩放比例，拖动结束后应用", '<div class="slider-demo"></div><span class="micro" style="width:34px;text-align:right">100%</span>'+action_button("重置", "f053", "ghost")),
        ("字体大小", "只缩放文字，不改变控件与间距", '<div class="slider-demo"></div><span class="micro" style="width:34px;text-align:right">100%</span>'+action_button("重置", "f053", "ghost")),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("音符描边", "为钢琴卷帘中的音符绘制细描边", switch(True)),
        ("最小边框宽度", "音符边框的最小显示宽度", '<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",16)+'</span><span class="val">0.50</span><span class="sbtn">'+icon("e145","",16)+'</span></div>'),
        ("力度填充样式", "在音符内部表现力度的方式", combo("自下而上")),
        ("GPU 裁剪", "使用 GPU 计算视口外裁剪，适合超大工程", switch(True)),
        ("其他轨道变灰", "聚焦当前轨道时弱化其他轨道", switch(False)),
        ("细节层次", "远景自动降低细节以保持流畅", switch(True)),
    ])
    out.append(settings_page(1,"外观","缩放、字体与渲染视觉选项",content,1))

    content = setting_group([
        ("界面语言","选择菜单、提示和对话框的显示语言",combo("简体中文（zh-CN）")),
    ]) + '<div class="set-sep"></div>' + '<div class="set-group" style="padding:14px"><div class="caption">语言切换后立即更新界面文字与系统字体回退，无需重启。</div></div>'
    out.append(settings_page(2,"语言","界面显示语言",content,2))

    content = setting_group([
        ("输出设备","音频播放使用的系统输出设备",combo("Studio")),
        ("MIDI 输入设备","外部键盘与控制器的输入端口",combo("未选择设备")),
        ("输入设备","录音与监听的输入设备",combo("默认输入")),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("录音监听","录音时监听输入信号",switch(False)),
        ("录音偏移","补偿输入与录音之间的延迟",'<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",16)+'</span><span class="val">0.0 ms</span><span class="sbtn">'+icon("e145","",16)+'</span></div>'),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("采样率","引擎输出采样率",combo("48000 Hz")),
        ("缓冲区大小","越小延迟越低，越大越稳定",combo("默认")),
        ("每键最大复音数","0 表示自动",'<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",16)+'</span><span class="val">8</span><span class="sbtn">'+icon("e145","",16)+'</span></div>'),
        ("忽略力度","低于该力度的音符按统一力度播放",'<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",16)+'</span><span class="val">1</span><span class="sbtn">'+icon("e145","",16)+'</span></div>'),
        ("插值","实时回放的重采样质量",combo("三次插值")),
    ])
    out.append(settings_page(3,"音频","输出、输入与引擎行为",content,3))

    content = setting_group([
        ("MIDI 导入编码","导入时文本事件的默认解码",combo("UTF-8")),
        ("MIDI 导出编码","导出时文本事件的编码",combo("UTF-8")),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("曲线插值","将自动化曲线展开为 MIDI 事件",switch(True)),
        ("曲线密度","每个插值段的间隔 tick",'<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",16)+'</span><span class="val">120 tick</span><span class="sbtn">'+icon("e145","",16)+'</span></div>'),
        ("RPN 完整展开","导出完整的 RPN 参数事件",switch(True)),
        ("删除空轨","导出时跳过没有事件的轨道",switch(False)),
        ("去重重叠音符","导出时折叠完全重叠的音符",switch(False)),
    ])
    out.append(settings_page(4,"MIDI 导出","导入导出编码与展开选项",content,4))

    content = setting_group([
        ("允许重叠音符","允许新建或移动的音符与其他音符重叠",switch(True)),
        ("重叠处理方式","不允许重叠时，如何解决冲突",combo("替换目标")),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("Clip 编辑","按片段边界约束编辑与量化",switch(True)),
        ("快速删除","快速删除音符的鼠标手势",combo("双击")),
    ])
    out.append(settings_page(5,"编辑","音符重叠与编辑手势",content,5))

    # shortcuts page with keyboard-ish section
    rows = [("新建工程","⌘N"),("保存","⌘S"),("导出音频","⇧⌘E"),("撤销","⌘Z"),("重做","⇧⌘Z"),("复制","⌘C"),("粘贴","⌘V"),("删除","Delete"),("播放 / 暂停","Space"),("选择工具","V"),("画笔工具","B"),("框选","⌘A")]
    row_html = "".join(f'<div class="list-row"><span class="grow">{n}</span><span class="kbd-cap">{k}</span></div>' for n,k in rows)
    keyboard = '<div class="list-card" style="padding:8px">' + "".join(f'<span class="kbd-cap" style="margin:3px">{k}</span>' for k in ["Esc","F1","F2","F3","F4","F5","F6","F7","F8","Tab","Q","W","E","R","T","Y","U","I","O","P","Caps","A","S","D","F","G","H","J","K","L","Shift","Z","X","C","V","B","N","M","Ctrl","Alt","Space","⌘"]) + '</div>'
    content = '<div class="set-group" style="padding:12px"><div class="section-kicker" style="margin-bottom:8px">键盘占用</div>'+keyboard+'</div><div class="set-sep"></div><div class="two-col"><div class="list-card">'+row_html[:len(row_html)//2]+'</div><div class="list-card">'+row_html[len(row_html)//2:]+'</div></div>'
    # wrap rows correctly by splitting strings at row boundaries
    content = '<div class="set-group" style="padding:12px"><div class="section-kicker" style="margin-bottom:8px">键盘占用</div>'+keyboard+'</div><div class="set-sep"></div><div class="list-card">'+row_html+'</div>'
    out.append(settings_page(6,"快捷键","键盘可视化与逐动作绑定",content,6,h=660))

    content = setting_group([
        ("自动保存","按固定间隔保存恢复副本，防止异常退出丢失编辑",switch(True)),
        ("自动保存间隔","两次自动保存之间的时间",combo("5 分钟")),
    ]) + '<div class="set-sep"></div><div class="set-group" style="padding:14px"><div class="caption">恢复副本保存在用户缓存目录，不会覆盖原始工程文件。</div></div>'
    out.append(settings_page(7,"保存","自动保存与恢复",content,7))

    content = '<div class="set-group"><div class="set-row"><div class="copy"><div class="hint">为所有未单独配置的通道提供默认音色库。通道专用配置可在 MIX 通道属性中打开。</div></div></div></div><div style="margin-top:12px">' + action_button("添加音色库","e145","primary") + ' ' + action_button("清空","e15b","ghost") + '</div><div class="list-card" style="margin-top:12px"><div class="list-row selected"><span class="grow">Studio Grand - Standard</span><span class="muted">SFZ</span><span class="right">已启用</span>'+switch(True)+'</div><div class="list-row"><span class="grow">GeneralUser GS</span><span class="muted">SF2</span><span class="right">已启用</span>'+switch(True)+'</div></div>'
    out.append(settings_page(8,"音色库","全局音色库与启用排序",content,8))

    files = [("打开工程","最近打开的目录"),("导入音频","录音与采样目录"),("导入 MIDI","MIDI 素材目录"),("选择封面","图片目录"),("音色库","SoundFont 目录"),("保存工程","工程归档目录"),("导出 MIDI","MIDI 输出目录"),("导出音频","音频输出目录"),("导出压缩包","归档输出目录")]
    rows = "".join(f'<div class="set-row"><div class="copy"><div class="title">{n}</div><div class="hint">{h}</div></div><div class="control"><span class="micro" style="max-width:180px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">/Users/jieneng/Music/{n}</span>{action_button("清除","","ghost")}{action_button("选择","","")}</div></div>' for n,h in files)
    out.append(settings_page(9,"文件","各类文件对话框的默认起始目录",'<div class="set-group">'+rows+'</div>',9,h=680))

    content = '<div class="set-group" style="padding:16px;display:flex;align-items:center;gap:16px"><div class="type-icon" style="width:40px;height:40px;border-radius:10px;background:rgba(255,107,116,.12);color:var(--danger);display:flex;align-items:center;justify-content:center">'+icon("e8b8","",22)+'</div><div class="copy" style="flex:1"><div class="title" style="font-size:13px;font-weight:600">恢复出厂设置</div><div class="hint" style="font-size:12px;color:var(--text-2)">重置所有设置与快捷键；不会修改工程文件。</div></div><button class="btn danger">恢复出厂设置</button></div>'
    out.append(settings_page(10,"恢复","重置设置与快捷键",content,10))
    return out

# ---------- Right panels 8 ----------
PANEL_TABS = ["音轨属性","通道属性","事件","图层","历史记录","音轨统计","歌曲统计","选框统计"]
def panel_shell(active, body, extra_css=""):
    tabs = "".join(f'<div class="panel-tab {"active" if t==active else ""}">{icon("e429","",15) if t==active else ""}{t}</div>' for t in PANEL_TABS[:5])
    html = f'''  <div class="panel-tabs">{tabs}</div>
  <div class="panel-body">{body}</div>'''
    return page(f"Panel-{panel_active_name.get(active,'X')}", f"右栏 · {active}", 340, 620, html, extra_css)

panel_active_name = {}

def build_panels():
    out = []
    # Track handled by hero page
    # Channel
    panel_active_name["通道属性"]="Channel"
    body = f'''
    <div class="inspector-head">
      <div class="track-avatar">{icon("e32d","",19)}</div>
      <div class="inspector-title-wrap"><div class="inspector-title">001 Track 1</div><div class="inspector-sub">1 条轨道 · LC 通道</div></div>
    </div>
    <div class="inspector-section"><div class="section-kicker">通道条</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">音量</div><div class="field-control">{input_box("0.0 dB")}</div></div>
      <div class="inspector-row"><div class="field-label">声像</div><div class="field-control">{input_box("0.00")}</div></div>
      <div class="inspector-row"><div class="field-label">静音 / 独奏</div><div class="field-control">{switch(False)}{switch(False)}</div></div>
    </div></div>
    <div class="inspector-section"><div class="section-kicker">路由</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">音频输出</div><div class="field-control">{combo("Master")}</div></div>
      <div class="inspector-row"><div class="field-label">Rack 输出</div><div class="field-control">{combo("共享一条")}</div></div>
    </div></div>
    <div class="inspector-section"><div class="section-kicker">默认乐器</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">跟随 MIDI</div><div class="field-control" style="justify-content:flex-end">{switch(True)}</div></div>
      <div class="inspector-row"><div class="field-label">音色</div><div class="field-control">{input_box("0")}<span class="micro" style="white-space:nowrap">Grand Piano</span></div></div>
      <div class="inspector-row"><div class="field-label">鼓通道</div><div class="field-control" style="justify-content:flex-end">{switch(False)}</div></div>
    </div></div>
    <div class="inspector-section"><div class="section-kicker">发送与插入</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">Master</div><div class="field-control"><span class="caption">0.0 dB · 推子后</span></div></div>
    </div></div>'''
    out.append(panel_shell("通道属性", body))

    # EventBrowser
    panel_active_name["事件"]="EventBrowser"
    events=[("1/0","音符","key 60 · vel 92 · gate 200"),("1/240","音符","key 64 · vel 92 · gate 200"),("1/480","音符","key 67 · vel 92 · gate 200"),("1/720","音符","key 72 · vel 92 · gate 200")]
    rows="".join(f'<div class="list-row" style="min-height:34px;display:grid;grid-template-columns:54px 62px 1fr;gap:6px"><span class="muted" style="text-align:right">{a}</span><span style="font-weight:600">{b}</span><span class="caption" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{c}</span></div>' for a,b,c in events)
    body = f'''
    <div style="display:flex;gap:8px;align-items:center">{combo("Track 1","1fr")}<button class="btn icon-only ghost">{icon("e3d3","",18)}</button></div>
    <div class="list-card" style="padding:4px">
      <div class="list-row" style="min-height:28px;display:grid;grid-template-columns:54px 62px 1fr;gap:6px;border-bottom:1px solid var(--border);border-radius:0"><span class="section-kicker" style="text-align:right">位置</span><span class="section-kicker">类型</span><span class="section-kicker">内容</span></div>
      {rows}
    </div>
    <div class="caption" style="padding:2px 4px">当前显示 4 个事件 · 点击行可跳转</div>'''
    out.append(panel_shell("事件", body))

    # Layers
    panel_active_name["图层"]="Layers"
    body = '''
    <div class="inspector-section"><div class="section-kicker">轨道</div><div class="list-card">
      <div class="list-row"><span class="color-chip" style="width:6px;height:20px;border-radius:3px;background:#7f8798"></span><span class="grow">000 Master</span><span class="micro">—</span></div>
      <div class="list-row selected"><span class="color-chip" style="width:6px;height:20px;border-radius:3px;background:#4a8ee2"></span><span class="grow">001 Track 1</span><span class="icon" style="font-size:17px;color:var(--accent)">&#xe899;</span><span class="icon" style="font-size:17px;color:var(--text-2)">&#xe8f4;</span></div>
      <div class="list-row"><span class="color-chip" style="width:6px;height:20px;border-radius:3px;background:#4fd1a1"></span><span class="grow">002 Track 2</span><span class="icon" style="font-size:17px;color:var(--text-3)">&#xe899;</span><span class="icon" style="font-size:17px;color:var(--text-2)">&#xe8f4;</span></div>
    </div></div>
    <div class="caption" style="padding:0 4px">单击行选择轨道；右侧图标分别切换显示与锁定。</div>'''
    out.append(panel_shell("图层", body))

    # History
    panel_active_name["历史记录"]="History"
    hist=[("添加音符",False),("添加音符",False),("添加音符",False),("添加音符",True),("开始",False)]
    rows=""
    for t,cur in reversed(hist):
        pill = '<span class="pill">当前</span>' if cur else ""
        rows += f'<div class="list-row {"selected" if cur else ""}" style="min-height:34px"><span class="grow" style="font-weight:{"600" if cur else "500"}">{t}</span>{pill}</div>'
    body = f'<div class="inspector-section"><div class="section-kicker">撤销栈</div><div class="list-card">{rows}</div></div>'
    out.append(panel_shell("历史记录", body))

    # Summary
    panel_active_name["音轨统计"]="Summary"
    body = '''<div class="inspector-section"><div class="section-kicker">当前轨道</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">音符数</div><div class="field-control" style="justify-content:flex-end;font-weight:600;font-size:18px">4</div></div>
      <div class="inspector-row"><div class="field-label">事件数</div><div class="field-control" style="justify-content:flex-end;font-weight:600;font-size:18px">0</div></div>
      <div class="inspector-row"><div class="field-label">音色</div><div class="field-control" style="justify-content:flex-end;font-weight:600">PC 0</div></div>
    </div></div>'''
    out.append(panel_shell("音轨统计", body))

    # Song
    panel_active_name["歌曲统计"]="Song"
    body = '''<div class="inspector-section"><div class="section-kicker">工程概览</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">PPQ</div><div class="field-control" style="justify-content:flex-end;font-weight:600">480</div></div>
      <div class="inspector-row"><div class="field-label">Tracks</div><div class="field-control" style="justify-content:flex-end;font-weight:600">2</div></div>
      <div class="inspector-row"><div class="field-label">Notes</div><div class="field-control" style="justify-content:flex-end;font-weight:600">4</div></div>
    </div></div>'''
    out.append(panel_shell("歌曲统计", body))

    # Selection
    panel_active_name["选框统计"]="Selection"
    body = '''<div class="inspector-section"><div class="section-kicker">选框</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">选框位置</div><div class="field-control" style="justify-content:flex-end">卷帘</div></div>
      <div class="inspector-row"><div class="field-label">选框数量</div><div class="field-control" style="justify-content:flex-end;font-weight:600">1</div></div>
      <div class="inspector-row"><div class="field-label">选中音符数</div><div class="field-control" style="justify-content:flex-end;font-weight:600">4</div></div>
      <div class="inspector-row"><div class="field-label">选中事件数</div><div class="field-control" style="justify-content:flex-end;font-weight:600">0</div></div>
    </div></div>
    <div class="inspector-section"><div class="section-kicker">范围</div><div class="inspector-card">
      <div class="inspector-row"><div class="field-label">时间跨度</div><div class="field-control" style="justify-content:flex-end">0 → 921 tick</div></div>
      <div class="inspector-row"><div class="field-label">琴键跨度</div><div class="field-control" style="justify-content:flex-end">0 → 255 key</div></div>
    </div></div>'''
    out.append(panel_shell("选框统计", body))
    return out

# ---------- Dialogs (except NewTrack) ----------
def dpage(name,title,w,h,inner,footer="",left_title=True,extra_css=""):
    body = dialog_shell(title, inner, footer, left_title=left_title, w=w,h=h, extra_css=extra_css)
    full = name if name.startswith("Dialog-") else f"Dialog-{name}"
    return page(full, title, w, h, body, extra_css)

def simple_dialog(name,title,w,h,content,footer,extra_css="", left_title=True):
    inner = f'<div class="dialog-body" style="padding-top:16px">{content}</div>'
    return dpage(name,title,w,h,inner,footer,left_title,extra_css)

def build_dialogs():
    out = []
    # About
    inner = f'''<div class="dialog-body centered-col" style="padding-top:22px;gap:8px">
      <div style="width:82px;height:82px;background:var(--text);-webkit-mask:url(../../assets/YINHE.svg) center/contain no-repeat;mask:url(../../assets/YINHE.svg) center/contain no-repeat"></div>
      <div class="h1" style="font-size:22px;margin-top:2px">Yinhe</div>
      <div class="micro">版本 0.1.0</div>
      <div class="divider" style="width:180px;margin:10px 0"></div>
      <div class="caption">作者：节能降耗</div>
      <div class="caption">版权 © 2026 节能降耗</div>
      <div class="caption">使用 Rust 与 egui 构建</div>
      <div class="caption" style="color:var(--accent)">github.com/buickmeow/yinhe</div>
      <div class="caption">许可证：MIT OR Apache-2.0</div>
    </div>'''
    out.append(page("Dialog-About","关于 Yinhe",400,430,f'<div class="titlebar">关于 Yinhe</div>{inner}'))

    # Memory
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px">
      <div class="set-group" style="padding:10px 12px"><div class="caption">内存分类追踪未启用（用 --features memtrace 编译开启）</div></div>
      <div class="set-group">
        <div class="set-row" style="padding:10px 12px"><div class="title">系统统计总内存 (RSS)</div><div class="control" style="font-weight:650">0.0 MB</div></div>
        <div class="set-row" style="padding:10px 12px"><div class="title">wgpu 显式 GPU 资源</div><div class="control" style="font-weight:650">26.7 MB</div></div>
        <div class="set-row" style="padding:10px 12px"><div class="title">Metal 驱动真实显存</div><div class="control" style="font-weight:650">33.7 MB</div></div>
      </div>
      <div class="caption">注：GPU 资源计数反映应用显式创建的 wgpu Texture/Buffer 大小，驱动层额外开销不纳入统计。</div>
    </div>'''
    out.append(page("Dialog-Memory","内存占用详情",330,290,f'<div class="titlebar">内存占用详情</div>{inner}'))

    # ErrorModal (modal overlay)
    body = f'''  <div style="position:absolute;inset:0;background:rgba(4,7,12,.62);display:flex;align-items:center;justify-content:center">
    <div style="width:460px;background:var(--surface);border-radius:14px;padding:20px;box-shadow:var(--shadow)">
      <div class="dlg-title" style="font-size:15px">Demo error</div>
      <div class="caption" style="margin-top:8px;color:var(--text)">This is a demo error message.</div>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:22px"><button class="btn ghost">复制</button><button class="btn primary">确定</button></div>
    </div>
  </div>'''
    out.append(page("Dialog-ErrorModal","出错了",960,720,body,f'body{{background:#000}}'))

    # Unsaved
    inner = f'<div class="dialog-body" style="padding-top:16px"><div class="dlg-title">当前工程尚未保存，是否保存？</div><div class="caption" style="margin-top:4px">不保存将丢失本次编辑。</div></div>'
    out.append(dpage("Dialog-Unsaved","尚未保存",420,170,inner,f'{btn("不保存","danger")}<span class="footer-spacer"></span>{btn("返回","ghost")}{btn("保存","primary")}'))

    # AutomationPicker
    rows=[]
    for i,(nm,val) in enumerate([("Pitch Bend",""),("CC 064 Sustain",""),("CC 072 Release","")]):
        rows.append(f'<div class="list-row {"selected" if i==0 else ""}"><span class="radio-dot {"on" if i==0 else ""}"></span><span class="grow">{nm}</span></div>')
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px">
      <div style="display:flex;align-items:center;gap:10px"><div class="caption" style="flex:1">XSynth · 11 个参数</div><div class="input" style="width:150px">搜索</div></div>
      <div class="list-card">
        <div class="list-row"><span class="radio-dot on"></span><span class="grow">自定义 CC</span><span class="stepper-inline"><span class="sbtn">{icon("e15b","",15)}</span><span class="val">0</span><span class="sbtn">{icon("e145","",15)}</span></span></div>
        <div class="list-row"><span class="radio-dot"></span><span class="grow">自定义 RPN</span><span class="stepper-inline"><span class="sbtn">{icon("e15b","",15)}</span><span class="val">0</span><span class="sbtn">{icon("e145","",15)}</span></span></div>
      </div>
      <div class="section-kicker" style="padding-left:4px">常用</div>
      <div class="list-card">{''.join(rows)}</div>
    </div>'''
    out.append(dpage("Dialog-AutomationPicker","添加自动化 — Master",520,520,inner,f'{btn("取消","ghost")}{btn("添加","primary")}'))

    # TapTempo
    inner = f'''<div class="dialog-body centered-col" style="padding-top:16px;gap:4px">
      <div style="font-size:44px;line-height:52px;font-weight:650;color:var(--text)">--</div>
      <div class="micro">BPM</div>
      <div class="micro" style="margin-top:4px">0 次敲击</div>
      <button class="btn primary" style="width:230px;height:58px;font-size:16px;border-radius:12px;margin-top:14px">敲击</button>
      <div class="micro" style="margin-top:10px">点击按钮或按空格键敲击</div>
    </div>'''
    out.append(dpage("Dialog-TapTempo","敲击测速",340,300,inner,f'<span class="footer-spacer"></span>{btn("重置","ghost")}'))

    # Filter
    def bound(label, lo, hi):
        return f'<div class="form-row"><div class="row-label" style="width:82px;flex-basis:82px;display:flex;align-items:center;gap:8px"><span class="check-box on">{icon("e668","",13)}</span>{label}</div><div class="row-control" style="gap:6px;justify-content:flex-end">{input_box(hi,"76px")}<span class="micro">~</span>{input_box(lo,"76px")}</div></div>'
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:8px">
      <div class="h2">音符属性</div>
      {bound("音高",0,127)}{bound("轨道",0,1)}{bound("力度",0,127)}{bound("长度",1,100000)}
      <div class="form-row"><div class="row-label" style="width:82px;flex-basis:82px;display:flex;align-items:center;gap:8px"><span class="check-box"></span>反选</div></div>
      <div class="h2" style="margin-top:6px">自动化</div>
      <div class="caption">当前工程没有自动化事件</div>
    </div>'''
    out.append(dpage("Dialog-Filter","选择筛选",480,470,inner,f'{btn("清除筛选","ghost")}<span class="footer-spacer"></span>{btn("取消","ghost")}{btn("应用","")}{btn("确定","primary")}'))

    # Scale
    roots=["C","C#","D","D#","E","F","F#","G","G#","A","A#","B"]
    scales=["Major","Minor","Harmonic Minor","Melodic Minor","Altered","Ionian","Dorian","Phrygian","Lydian","Mixolydian","Aeolian","Locrian"]
    left="".join(f'<div class="list-row {"selected" if x=="C" else ""}" style="min-height:30px;padding:3px 10px">{x}</div>' for x in roots)
    mid="".join(f'<div class="list-row {"selected" if x=="Major" else ""}" style="min-height:30px;padding:3px 10px">{x}</div>' for x in scales)
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:12px">
      <div class="three-col" style="grid-template-columns:76px 172px 1fr">
        <div><div class="micro" style="margin-bottom:4px">根音</div><div class="list-card" style="padding:3px">{left}</div></div>
        <div><div class="micro" style="margin-bottom:4px">音阶</div><div class="list-card" style="padding:3px">{mid}</div></div>
        <div><div class="micro" style="margin-bottom:4px">&nbsp;</div><div class="list-card" style="height:336px;background:linear-gradient(to bottom,var(--text) 0 12%,var(--surface-2) 12%);position:relative">{''.join(f'<div style="position:absolute;left:{18+((i*13)%60)}%;top:{18+i*20}px;width:36%;height:10px;border-radius:3px;background:var(--accent);opacity:.8"></div>' for i in range(8))}</div></div>
      </div>
      <div class="caption" style="padding-left:4px">名称：C Major</div>
      <div style="display:flex;gap:16px;padding-left:4px"><span class="caption" style="display:flex;align-items:center;gap:6px"><span class="check-box on">{icon("e668","",13)}</span>覆盖显示</span><span class="caption" style="display:flex;align-items:center;gap:6px"><span class="check-box on">{icon("e668","",13)}</span>工程事件</span></div>
    </div>'''
    out.append(dpage("Dialog-Scale","调式",620,520,inner,f'{btn("取消","ghost")}{btn("确定","primary")}'))

    # InsertBpm
    inner = f'<div class="dialog-body" style="padding-top:14px;gap:8px"><div class="caption">位置：1.1.0</div><div class="form-row"><div class="row-label">BPM…</div><div class="row-control">{input_box("120.0 BPM")}</div></div></div>'
    out.append(dpage("Dialog-InsertBpm","插入 BPM",360,170,inner,f'{btn("取消","ghost")}{btn("确定","primary")}'))

    # InsertTimeSig
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:8px"><div class="caption">位置：1.1.0</div>
      <div style="display:flex;justify-content:center;align-items:center;gap:10px;margin-top:4px">{input_box("4","86px")}<span class="h1" style="font-weight:500">/</span><div class="combo" style="width:86px"><span>2</span>{icon("e5d7","chev",18)}</div></div>
    </div>'''
    out.append(dpage("Dialog-InsertTimeSig","插入拍号",360,170,inner,f'{btn("取消","ghost")}{btn("确定","primary")}'))

    # InsertPc
    inner = f'<div class="dialog-body" style="padding-top:14px;gap:8px"><div class="caption">位置：1.1.0</div><div class="form-row"><div class="row-label">音色</div><div class="row-control">{input_box("0")}</div></div><div class="caption">Demo</div></div>'
    out.append(dpage("Dialog-InsertPc","插入音色（PC）",360,190,inner,f'{btn("取消","ghost")}{btn("确定","primary")}'))

    # AudioSwitch
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:6px">
      <div class="dlg-title">检测到音频设备列表变更。</div>
      <div class="caption">选择一个新的输出设备，或保持当前设备：</div>
      <div class="list-card" style="margin-top:6px"><div class="list-row"><span class="grow">Studio</span><span class="right">默认</span></div><div class="list-row"><span class="grow">Monitor</span></div></div>
    </div>'''
    out.append(dpage("Dialog-AudioSwitch","音频设备切换",480,300,inner,f'{btn("退出 Yinhe","danger")}{btn("刷新设备列表","ghost")}<span class="footer-spacer"></span>{btn("保持当前设备","primary")}'))

    # AutosaveRecovery
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px"><div class="caption">检测到上次异常退出时自动保存的内容，要恢复吗？</div>
      <div class="list-card"><div class="list-row"><span class="grow" style="font-weight:600">demo.yin</span><span class="right">12-15 21:51</span></div><div class="list-row"><span class="caption">demo.yin</span></div></div>
    </div>'''
    out.append(dpage("Dialog-AutosaveRecovery","恢复自动保存",480,230,inner,f'{btn("丢弃","danger")}<span class="footer-spacer"></span>{btn("恢复","primary")}'))

    # ArchivePicker
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px">
      <div class="h2">来源: demo.7z</div>
      <div class="input" style="width:100%">搜索文件...</div>
      <div class="list-card"><div class="list-row selected"><span class="grow">demo.mid</span><span class="right">12.4 KB</span></div><div class="list-row"><span class="grow">track-02.mid</span><span class="right">8.1 KB</span></div><div class="list-row"><span class="grow">cover.png</span><span class="right">142 KB</span></div></div>
    </div>'''
    out.append(dpage("Dialog-ArchivePicker","选择 MIDI 文件",560,400,inner,f'<span class="footer-spacer micro">3 个文件</span>{btn("取消","ghost")}{btn("确认","primary")}'))

    # ArchivePassword
    inner = f'''<div class="dialog-body" style="padding-top:16px;gap:8px">
      <div class="dlg-title">压缩包 demo.7z 需要密码</div>
      <div class="caption">密码错误，请重试</div>
      <div style="display:flex;gap:8px;align-items:center;margin-top:4px"><div class="input" style="flex:1">请输入密码</div><button class="btn icon-only ghost">{icon("e8f4","",18)}</button></div>
    </div>'''
    out.append(dpage("Dialog-ArchivePassword","输入密码",460,220,inner,f'{btn("取消","ghost")}{btn("确认","primary")}'))

    # ExportSettings
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px">
      <div class="form-row"><div class="row-label">位深度</div><div class="row-control">{combo("24-bit")}</div></div>
      <div class="form-row"><div class="row-label">采样率</div><div class="row-control">{combo("跟随全局 (48000 Hz)")}</div></div>
      <div style="display:flex;align-items:center;gap:8px;padding-left:4px;margin-top:4px"><span class="check-box on">{icon("e668","",13)}</span><span>写入歌曲信息（歌名/音乐人/专辑等）</span></div>
    </div>'''
    out.append(dpage("Dialog-ExportSettings","导出音频",420,230,inner,f'{btn("取消","ghost")}{btn("导出","primary")}'))

    # Midi7z
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:8px">
      <div class="caption">选择压缩格式：7z 体积最小，zip 兼容性最好。</div>
      <div class="list-card"><div class="list-row selected"><span class="radio-dot on"></span><span class="grow">7z（LZMA2，推荐）</span></div><div class="list-row"><span class="radio-dot"></span><span class="grow">zip（Deflate，兼容优先）</span></div></div>
    </div>'''
    out.append(dpage("Dialog-Midi7z","导出压缩 MIDI",420,220,inner,f'{btn("取消","ghost")}{btn("导出","primary")}'))

    # ProjectSettings (long settings page in window)
    ps_rows = setting_group([
        ("项目名称","写入 MIDI 元数据与第 1 轨名称",input_box("Demo Project","200px")),
        ("艺术家","歌曲艺术家与署名",input_box("Artist","200px")),
        ("版权","版权信息",input_box("© 2026","200px")),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("PPQ","每四分音符的脉冲数",'<div class="stepper-inline"><span class="sbtn">'+icon("e15b","",15)+'</span><span class="val">480</span><span class="sbtn">'+icon("e145","",15)+'</span></div>'),
        ("工作时间","累计前台编辑时间",'<span class="caption" style="font-weight:600">00:00:00</span>'),
    ]) + '<div class="set-sep"></div>' + setting_group([
        ("专辑","专辑名称",input_box("Album","200px")),
        ("流派","音乐流派",input_box("Electronic","200px")),
        ("年份","发行年份",input_box("2026","120px")),
    ])
    inner = f'<div class="dialog-body" style="padding:14px 20px 0;overflow:hidden"> {ps_rows} </div>'
    out.append(dpage("Dialog-ProjectSettings","工程设置",520,560,inner,f'{btn("取消","ghost")}{btn("保存","primary")}'))

    # SynthConfig
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:10px">
      <div class="list-card"><div class="list-row selected"><span class="radio-dot on"></span><span class="grow">默认音色库（全局）</span></div><div class="list-row"><span class="radio-dot"></span><span class="grow">此通道专用音色库</span></div></div>
      <div class="caption">所有未单独配置的通道使用全局音色库</div>
      <div class="h2" style="margin-top:6px">当前全局音色库</div>
      <div class="list-card" style="padding:14px"><div class="caption">（未配置音色库）</div></div>
      <div class="caption">可在「设置 → 音色库」中编辑全局音色库</div>
    </div>'''
    out.append(page("Dialog-SynthConfig","Yinhe · A01",400,420,f'<div class="titlebar">Yinhe · A01<span class="icon close-btn">&#xe5cd;</span></div>{inner}'))

    # InstrumentParams
    cats = ["全部","音色","音量","包络","音高"]
    left = "".join(f'<div class="list-row {"selected" if c=="全部" else ""}" style="min-height:30px;padding:4px 10px">{c}</div>' for c in cats)
    params = [("Brightness","0 ct"),("Resonance","0.0 dB"),("Volume","0.0 dB"),("Pan","0.00"),("Attack","1.00 x"),("Release","1.00 x"),("Tune","0.0 ct")]
    prows = "".join(f'<div class="inspector-row" style="min-height:54px"><div class="field-control" style="gap:10px"><div style="width:34px;height:34px;border-radius:50%;background:var(--surface-3);position:relative"><div style="position:absolute;left:14px;top:3px;width:3px;height:14px;border-radius:2px;background:var(--accent);transform:rotate(25deg)"></div></div><div style="display:flex;flex-direction:column;gap:2px"><span style="font-weight:600">{n}</span><span class="micro">{v}</span></div></div><span class="icon" style="font-size:16px;color:var(--text-3)">&#xf053;</span></div>' for n,v in params)
    inner = f'''<div class="dialog-body" style="padding-top:12px;gap:10px">
      <div style="display:flex;justify-content:flex-end"><button class="btn icon-only ghost">{icon("f053","",17)}</button></div>
      <div style="display:flex;gap:14px;min-height:0;flex:1"><div class="list-card" style="width:104px;padding:4px">{left}</div><div class="list-card" style="flex:1;overflow:hidden">{prows}</div></div>
    </div>'''
    out.append(page("Dialog-InstrumentParams","乐器参数 — A01",540,540,f'<div class="titlebar left">乐器参数 — A01<span class="icon close-btn">&#xe5cd;</span></div>{inner}'))

    # PluginPicker
    tabs = icon("e8b3","",19)+icon("e521","",19)+icon("e40a","",19)+icon("e312","",19)
    tabcol = f'<div style="display:flex;flex-direction:column;align-items:center;gap:6px;padding-top:8px"><div style="width:32px;height:32px;border-radius:8px;background:var(--accent-soft);color:var(--accent);display:flex;align-items:center;justify-content:center">'+icon("e8b3","",18)+'</div>'+"".join(f'<div style="width:32px;height:32px;display:flex;align-items:center;justify-content:center;color:var(--text-3)">{icon(cp,"",18)}</div>' for cp in ["e521","e40a","e312"])+'</div>'
    rows = '<div class="list-row selected"><span class="grow">XSynth</span><span class="right">Yinhe</span></div><div class="list-row"><span class="grow">Surge XT</span><span class="right">CLAP</span></div><div class="list-row"><span class="grow">Vital</span><span class="right">VST3</span></div><div class="list-row"><span class="grow">Dexed</span><span class="right">VST3</span></div>'
    inner = f'''<div style="display:grid;grid-template-columns:50px 1fr 196px;gap:12px;flex:1;min-height:0;padding:0 12px 0 0">
      {tabcol}
      <div style="display:flex;flex-direction:column;gap:8px;min-width:0"><div class="input" style="width:100%">搜索</div><div class="list-card" style="flex:1;overflow:hidden">{rows}</div></div>
      <div style="display:flex;flex-direction:column;gap:6px;padding-top:4px"><div class="h2">XSynth</div><div class="micro">内置合成器 · Yinhe</div><div class="caption" style="margin-top:4px">选择要插入设备链的内容</div><div style="flex:1"></div><div style="display:flex;justify-content:flex-end;gap:8px">{btn("取消","ghost")}{btn("好","primary")}</div></div>
    </div>'''
    out.append(page("Dialog-PluginPicker","插件选择器",680,460,f'<div class="titlebar">插件选择器<span class="icon close-btn">&#xe5cd;</span></div>{inner}'))

    # Batch
    def batch_field(label, val):
        return f'<div class="form-row"><div class="row-label">{label}</div><div class="row-control">{input_box(val,"120px")}</div></div>'
    inner = f'''<div class="dialog-body" style="padding-top:14px;gap:8px">
      {batch_field("Velocity","92")}{batch_field("Gate","200")}{batch_field("Key","—")}{batch_field("Tick","—")}
      <div class="h2" style="margin-top:8px">变速</div>
      {batch_field("Tick","921")}{batch_field("小节.tick","1.2.441")}{batch_field("倍率","1")}
      <div style="display:flex;gap:8px;justify-content:flex-end;margin-top:8px">{action_button("垂直翻转","e5d7","")}{action_button("水平翻转","e5cc","")}</div>
    </div>'''
    out.append(dpage("Dialog-Batch","批处理",420,520,inner,f'<span class="footer-spacer"></span>{btn("确定","")}'))
    return out

def main():
    pages = []
    pages += build_settings()
    pages += build_panels()
    pages += build_dialogs()
    # include hero pages (custom) into manifest separately
    manifest = [{"name":n,"title":t,"w":w,"h":h} for n,t,w,h in pages]
    (ROOT / "redesign" / "pages_manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2))
    print("generated", len(manifest), "page htmls")

if __name__ == "__main__":
    main()
