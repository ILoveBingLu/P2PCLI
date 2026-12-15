#!/usr/bin/env python3
"""生成首页设备地图的点阵（app/src/components/deviceMapDots.json）。

陆地轮廓来自 Natural Earth 的 ne_50m_land.geojson（公有领域，https://www.naturalearthdata.com）。
只画陆地、不画国界：地图是示意用的点阵，不表示任何疆域。

用法：python3 -I scripts/gen-map-dots.py ne_50m_land.geojson > app/src/components/deviceMapDots.json
（geojson 从 https://github.com/nvkelso/natural-earth-vector/tree/master/geojson 下载）

投影是墨卡托：横向每列经度一样宽，纵向按墨卡托的 y 等距取行，这样点阵是方的。
每个视图存每一行有陆地的列（游程编码：起点、长度、起点、长度……），前端照同样的投影把设备的经纬度换成位置。
"""
import json
import math
import sys

# 名字 → (西经, 东经, 南纬, 北纬, 列数)。
# world 是全球的粗点阵；asia 是东亚一块的细点阵（0.25 度一格），前端按设备所在的范围裁一块、再按大小隔几格取一个点
VIEWS = {
    "world": (-180.0, 180.0, -56.0, 76.0, 180),
    "asia": (60.0, 150.0, -10.0, 56.0, 360),
}

def merc(lat):
    return math.log(math.tan(math.pi / 4 + math.radians(lat) / 2))

def unmerc(y):
    return math.degrees(math.atan(math.sinh(y)))

with open(sys.argv[1], encoding="utf-8") as f:
    land = json.load(f)

rings = []
for feat in land["features"]:
    g = feat["geometry"]
    polys = [g["coordinates"]] if g["type"] == "Polygon" else g["coordinates"]
    for poly in polys:
        rings.extend(poly)

# 每条边：(纬度低端, 纬度高端, 起点, 终点)，扫描线只看跨过这一行纬度的边
edges = []
for ring in rings:
    for (x1, y1), (x2, y2) in zip(ring, ring[1:] + ring[:1]):
        if y1 != y2:
            edges.append((min(y1, y2), max(y1, y2), x1, y1, x2, y2))
edges.sort()

def crossings(lat):
    xs = []
    for lo, hi, x1, y1, x2, y2 in edges:
        if lo > lat:
            break
        if lat < hi:
            xs.append(x1 + (lat - y1) * (x2 - x1) / (y2 - y1))
    xs.sort()
    return xs

out = {}
for name, (w, e, s, n, cols) in VIEWS.items():
    step_lng = (e - w) / cols
    step_y = math.radians(step_lng)  # 墨卡托下横竖同一个比例
    top, bottom = merc(n), merc(s)
    rows = round((top - bottom) / step_y)
    runs = []
    for r in range(rows):
        lat = unmerc(top - (r + 0.5) * step_y)
        xs = crossings(lat)
        inside = [False] * cols
        # 奇偶规则：两两之间是陆地（洞也自然挖掉）
        for a, b in zip(xs[0::2], xs[1::2]):
            c0 = max(0, math.ceil((a - w) / step_lng - 0.5))
            c1 = min(cols - 1, math.floor((b - w) / step_lng - 0.5))
            for c in range(c0, c1 + 1):
                inside[c] = True
        row, c = [], 0
        while c < cols:
            if inside[c]:
                start = c
                while c < cols and inside[c]:
                    c += 1
                row += [start, c - start]
            else:
                c += 1
        runs.append(row)
    out[name] = {"west": w, "east": e, "south": s, "north": n, "cols": cols, "rows": rows, "runs": runs}

json.dump(out, sys.stdout, separators=(",", ":"))
print()
