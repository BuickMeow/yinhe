#!/usr/bin/env python3
"""Turn exported egui paint primitives into self-contained HTML calibration pages."""
import json, sys, html
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets"
OUT = ROOT / "calibration" / "html"

def rgba(c, opacity=1.0):
    r,g,b,a = c
    a = max(0,min(255,a)) * opacity/255.0
    return f"rgba({r},{g},{b},{a:.3f})"

def css_rgba(c, opacity=1.0):
    return rgba(c, opacity)

def font_weight(name):
    return 400 if "material" in name else 500

def font_family(name):
    if "outlined" in name:
        return "'Material Symbols Outlined'"
    if "material" in name:
        return "'Material Symbols Filled'"
    if name == "monospace":
        return "ui-monospace, Menlo, monospace"
    return "'SF Pro Text', -apple-system, BlinkMacSystemFont, 'PingFang SC', 'Hiragino Sans GB', sans-serif"

def shape_svg(s):
    k = s["kind"]
    def clip_style():
        l,t,r,b = s["clip"]
        return f"position:absolute;left:{l}px;top:{t}px;width:{max(0,r-l)}px;height:{max(0,b-t)}px;overflow:hidden"
    def svg_style():
        l,t,r,b = s["clip"]
        return (f'position:absolute;left:{l}px;top:{t}px;width:{max(0,r-l)}px;height:{max(0,b-t)}px;overflow:hidden', l,t,r-l,b-t)
    if k == "rect":
        style,l,t,w,h = svg_style()
        x0,y0,x1,y1 = s["rect"]
        x,y,ww,hh = x0,y0,x1-x0,y1-y0
        sw, sc = s["stroke"]
        has_fill = s["fill"][3] > 0
        has_stroke = sw > 0 and sc[3] > 0
        if not has_fill and not has_stroke:
            return ""
        # SVG has centered strokes; egui StrokeKind::Inside -> inset by half width
        if has_stroke:
            dx = 0.0
            if s.get("stroke_kind") == "Inside":
                dx = sw*0.5
            elif s.get("stroke_kind") == "Outside":
                dx = -sw*0.5
            x += dx; y += dx; ww -= 2*dx; hh -= 2*dx
        radii = s.get("radius") or [0,0,0,0]
        r = max(radii)
        rx = min(r, ww/2, hh/2)
        fill = css_rgba(s["fill"]) if has_fill else "none"
        stroke = css_rgba(sc) if has_stroke else "none"
        extra = ""
        if abs(s.get("angle",0.0)) > 1e-5:
            cx,cy = (x0+x1)/2,(y0+y1)/2
            extra = f' transform="rotate({s["angle"]*180/3.141592653589793} {cx} {cy})"'
        if all(abs(q-radii[0]) < 0.01 for q in radii):
            el = f'<rect x="{x:.3f}" y="{y:.3f}" width="{max(0,ww):.3f}" height="{max(0,hh):.3f}" rx="{rx:.3f}" ry="{rx:.3f}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.3f}"{extra}/>'
        else:
            # independent corner radii via path
            nw,ne,swr,se = radii
            pts = []
            def arc(cx,cy,r,sx,sy,ex,ey):
                return f"A {r} {r} 0 0 1 {ex} {ey}" if r>0 else f"L {ex} {ey}"
            p = (f"M {x+nw} {y} L {x+ww-ne} {y} {arc(x+ww-ne,y+ne,ne,x+ww-ne,y,x+ww,y+ne)} "
                 f"L {x+ww} {y+hh-se} {arc(x+ww-se,y+hh-se,se,x+ww,y+hh-se,x+ww-se,y+hh)} "
                 f"L {x+swr} {y+hh} {arc(x+swr,y+hh-swr,swr,x+swr,y+hh,x,y+hh-swr)} "
                 f"L {x} {y+nw} {arc(x+nw,y+nw,nw,x,y+nw,x+nw,y)} Z")
            el = f'<path d="{p}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.3f}"{extra}/>'
        return f'<svg style="{style}" viewBox="{l} {t} {w} {h}">{el}</svg>'
    if k == "line":
        style,l,t,w,h = svg_style()
        sw, sc = s["stroke"]
        if sw <= 0 or sc[3] == 0: return ""
        (x1,y1),(x2,y2) = s["points"]
        return f'<svg style="{style}" viewBox="{l} {t} {w} {h}"><line x1="{x1:.3f}" y1="{y1:.3f}" x2="{x2:.3f}" y2="{y2:.3f}" stroke="{rgba(sc)}" stroke-width="{sw:.3f}" stroke-linecap="round"/></svg>'
    if k == "circle":
        style,l,t,w,h = svg_style()
        cx,cy = s["center"]; r = s["radius"]
        sw, sc = s["stroke"]
        fill = rgba(s["fill"]) if s["fill"][3] > 0 else "none"
        stroke = rgba(sc) if sw > 0 and sc[3] > 0 else "none"
        if fill == "none" and stroke == "none": return ""
        return f'<svg style="{style}" viewBox="{l} {t} {w} {h}"><circle cx="{cx:.3f}" cy="{cy:.3f}" r="{r:.3f}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.3f}"/></svg>'
    if k == "ellipse":
        style,l,t,w,h = svg_style()
        cx,cy = s["center"]; rx,ry = s["radius"]
        sw, sc = s["stroke"]
        fill = rgba(s["fill"]) if s["fill"][3] > 0 else "none"
        stroke = rgba(sc) if sw > 0 and sc[3] > 0 else "none"
        if fill == "none" and stroke == "none": return ""
        return f'<svg style="{style}" viewBox="{l} {t} {w} {h}"><ellipse cx="{cx:.3f}" cy="{cy:.3f}" rx="{rx:.3f}" ry="{ry:.3f}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.3f}"/></svg>'
    if k == "path":
        style,l,t,w,h = svg_style()
        pts = s["points"]
        if len(pts) < 2: return ""
        sw, sc = s["stroke"]
        fill = rgba(s["fill"]) if s["fill"][3] > 0 else "none"
        stroke = rgba(sc) if sw > 0 and sc[3] > 0 else "none"
        if fill == "none" and stroke == "none": return ""
        pstr = " ".join(f"{x:.3f},{y:.3f}" for x,y in pts)
        if s.get("closed"):
            el = f'<polygon points="{pstr}" fill="{fill}" stroke="{stroke}" stroke-width="{sw:.3f}" stroke-linejoin="round"/>'
        else:
            el = f'<polyline points="{pstr}" fill="none" stroke="{stroke}" stroke-width="{sw:.3f}" stroke-linecap="round" stroke-linejoin="round"/>'
        return f'<svg style="{style}" viewBox="{l} {t} {w} {h}">{el}</svg>'
    return ""

def text_html(s):
    l,t,r,b = s["clip"]
    px,py = s["pos"]
    clip_style = f"position:absolute;left:{l}px;top:{t}px;width:{max(0,r-l)}px;height:{max(0,b-t)}px;overflow:hidden"
    sections = s.get("sections") or []
    rows = s.get("rows") or []
    opacity = s.get("opacity",1.0)
    if not rows:
        return ""
    parts = []
    # Multi-section single-row text (e.g. icon+text LayoutJob with different fonts)
    job_text = s.get("text","")
    if len(rows) == 1 and len(sections) > 1:
        row = rows[0]
        text = "".join(sec["text"] for sec in sections)
        if text == row["text"]:
            spans = []
            for sec in sections:
                ch = html.escape(sec["text"])
                color = rgba(sec["color"], opacity)
                ff = font_family(sec["family"])
                bg = ""
                if sec["background"][3] > 0:
                    bg = f"background:{rgba(sec['background'],opacity)};"
                ls = f"letter-spacing:{sec['letter_spacing']}px;" if abs(sec.get("letter_spacing",0))>1e-4 else ""
                fw = font_weight(sec["family"])
                spans.append(f'<span style="font-family:{ff};font-weight:{fw};font-size:{sec["size"]}px;color:{color};{bg}{ls}">{ch}</span>')
            parts.append(f'<div style="position:absolute;left:{px-clip_x(l):.3f}px;top:{py + row["pos"][1] - t:.3f}px;height:{row["size"][1]:.3f}px;line-height:{row["size"][1]:.3f}px;white-space:pre;">{"".join(spans)}</div>')
            return f'<div style="{clip_style}">{"".join(parts)}</div>'
    # Default: one div per row (preserves egui wrapped/elided line breaks)
    sec0 = sections[0] if sections else {"size":13,"family":"proportional","color":[220,220,220,255],"background":[0,0,0,0],"letter_spacing":0,"line_height":None}
    ff = font_family(sec0["family"])
    fw = font_weight(sec0["family"])
    fs = sec0["size"]
    color = rgba(sec0["color"], opacity)
    ls = f"letter-spacing:{sec0['letter_spacing']}px;" if abs(sec0.get("letter_spacing",0))>1e-4 else ""
    for row in rows:
        txt = row["text"]
        if txt == "": continue
        lh = row["size"][1]
        top = py + row["pos"][1] - t
        left = px + row["pos"][0] - l
        parts.append(f'<div style="position:absolute;left:{left:.3f}px;top:{top:.3f}px;height:{lh:.3f}px;line-height:{lh:.3f}px;font-family:{ff};font-weight:{fw};font-size:{fs}px;color:{color};{ls}white-space:pre;">{html.escape(txt)}</div>')
    return f'<div style="{clip_style}">{"".join(parts)}</div>'

def clip_x(x): return x

def make_page(data, title):
    w,h = data["width"], data["height"]
    bg = rgba(data["bg"])
    shapes = data["shapes"]
    if shapes and shapes[0].get("kind") == "rect":
        x0,y0,x1,y1 = shapes[0]["rect"]
        if x0 <= 0 and y0 <= 0 and x1 >= w and y1 >= h and shapes[0]["fill"][3] < 255:
            bg = "rgb(0,0,0)"
    out = []
    is_about = "About" in title
    for s in shapes:
        if is_about and s.get("kind") == "rect":
            x0,y0,x1,y1 = s["rect"]
            if abs(x0-148)<1 and abs(y0-64)<1 and abs(x1-x0-104)<1:
                fill = s["fill"]
                col = f"rgb({fill[0]},{fill[1]},{fill[2]})"
                out.append(f'<div style="position:absolute;left:{x0}px;top:{y0}px;width:{x1-x0}px;height:{y1-y0}px;background:{col};-webkit-mask:url(../../assets/YINHE.svg) center/contain no-repeat;mask:url(../../assets/YINHE.svg) center/contain no-repeat;"></div>')
                continue
        if s["kind"] == "text":
            out.append(text_html(s))
        else:
            out.append(shape_svg(s))
    body = "\n".join(x for x in out if x)
    return f'''<!doctype html>
<html lang="zh-CN"><meta charset="utf-8"><title>{html.escape(title)} — calibration</title>
<style>
@font-face{{font-family:"Material Symbols Filled";src:url("../../assets/MaterialSymbolsRounded-Filled.ttf") format("truetype");font-weight:400}}
@font-face{{font-family:"Material Symbols Outlined";src:url("../../assets/MaterialSymbolsRounded-Regular.ttf") format("truetype");font-weight:400}}
*{{box-sizing:border-box;margin:0;padding:0}}
html,body{{width:{w}px;height:{h}px;overflow:hidden;background:{bg}}}
body{{position:relative;color:#dcdcdc;-webkit-font-smoothing:antialiased}}
svg{{display:block}}
</style>
<body>
{body}
</body></html>'''

def main():
    src = Path(sys.argv[1] if len(sys.argv)>1 else "target/ui-gallery-json")
    OUT.mkdir(parents=True, exist_ok=True)
    files = sorted(src.glob("*.json"))
    index_rows = []
    for f in files:
        data = json.loads(f.read_text())
        name = f.stem
        title = name
        page = make_page(data, title)
        (OUT / (name + ".html")).write_text(page)
        index_rows.append((name, data["width"], data["height"]))
    idx = ['<!doctype html><meta charset="utf-8"><title>Yinhe 校准 HTML 图册</title>',
           '<style>body{font:14px system-ui;background:#292a30;color:#fff;margin:3%}main{display:grid;grid-template-columns:repeat(auto-fit,minmax(320px,1fr));gap:24px}a{color:inherit;text-decoration:none}img{display:block;max-width:100%;margin:8px auto;background:#111}small{opacity:.7}</style>',
           '<h1>Yinhe 校准 HTML 图册（1:1 shape 导出）</h1><main>']
    for name,w,h in index_rows:
        idx.append(f'<a href="{name}.html">{name} <small>{w} × {h}</small><img loading="lazy" src="../screens/{name}.png" alt="{name}"></a>')
    idx.append('</main>')
    (OUT / "index.html").write_text("\n".join(idx))
    print(f"generated {len(files)} html pages to {OUT}")

if __name__ == "__main__":
    main()
