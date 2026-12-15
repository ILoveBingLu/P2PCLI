#!/usr/bin/env python3
"""生成 IP 归属地 → 经纬度的表（crates/server/geo/coords.tsv），牵线服务查到城市后用它换成坐标，给桌面端的设备地图用。

数据来源：
- ip2region（Apache-2.0 / MIT）的 ipv4_source.txt：列出库里出现的所有“国家|省份|城市”组合
- GeoNames（CC-BY 4.0，https://www.geonames.org）的 cities1000.txt、admin1CodesASCII.txt、countryInfo.txt：城市坐标

用法：python3 -I gen_coords.py 数据目录 > coords.tsv
数据目录里放上面四个文件（GeoNames 的从 https://download.geonames.org/export/dump/ 下，cities1000.zip 要解压）。

输出每行：国家<TAB>省份<TAB>城市<TAB>纬度<TAB>经度，字段跟 ip2region 原样一致，没有的写 0。
城市找不到坐标的不输出，查的时候退到省份（“省份|0”），再退到国家（“0|0”）。
"""
import collections
import sys

d = sys.argv[1]

def read_tsv(name):
    with open(f"{d}/{name}", encoding="utf-8") as f:
        return [l.rstrip("\n").split("\t") for l in f if not l.startswith("#")]

# geonameid, name, asciiname, alternatenames, lat, lng, fclass, fcode, cc, cc2, admin1, admin2, admin3, admin4, population
cities = read_tsv("cities1000.txt")
admin1 = {r[0]: (r[1], r[2]) for r in read_tsv("admin1CodesASCII.txt") if len(r) > 2}
countries = {r[0]: r for r in read_tsv("countryInfo.txt") if len(r) > 5}

RANK = {"PPLC": 0, "PPLA": 1, "PPLA2": 2, "PPLA3": 3, "PPLA4": 4}

def best(cands):
    return min(cands, key=lambda r: (RANK.get(r[7], 9), -int(r[14] or 0)))

by_name = collections.defaultdict(list)  # (国家代码, 名字) -> 城市
for r in cities:
    for n in {r[1], r[2], *r[3].split(",")}:
        if n:
            by_name[(r[8], n)].append(r)
by_name_lower = collections.defaultdict(list)
for (cc, n), rs in by_name.items():
    by_name_lower[(cc, n.lower())].extend(rs)

# ip2region 的省份 → GeoNames 的国家代码、一级行政区代码
CN_PROVINCES = {
    "北京市": "22", "天津市": "28", "上海市": "23", "重庆市": "33", "河北省": "10", "山西省": "24", "内蒙古": "20",
    "辽宁省": "19", "吉林省": "05", "黑龙江省": "08", "江苏省": "04", "浙江省": "02", "安徽省": "01", "福建省": "07",
    "江西省": "03", "山东省": "25", "河南省": "09", "湖北省": "12", "湖南省": "11", "广东省": "30", "广西": "16",
    "海南省": "31", "四川省": "32", "贵州省": "18", "云南省": "29", "西藏": "14", "陕西省": "26", "甘肃省": "15",
    "青海省": "06", "宁夏": "21", "新疆": "13",
}
SPECIAL = {"香港特别行政区": "HK", "澳门特别行政区": "MO", "台湾省": "TW"}

# 省会（省份那一级的坐标用它）
CAPITALS = {
    "北京市": "北京市", "天津市": "天津市", "上海市": "上海市", "重庆市": "重庆市", "河北省": "石家庄市", "山西省": "太原市",
    "内蒙古": "呼和浩特市", "辽宁省": "沈阳市", "吉林省": "长春市", "黑龙江省": "哈尔滨市", "江苏省": "南京市",
    "浙江省": "杭州市", "安徽省": "合肥市", "福建省": "福州市", "江西省": "南昌市", "山东省": "济南市", "河南省": "郑州市",
    "湖北省": "武汉市", "湖南省": "长沙市", "广东省": "广州市", "广西": "南宁市", "海南省": "海口市", "四川省": "成都市",
    "贵州省": "贵阳市", "云南省": "昆明市", "西藏": "拉萨市", "陕西省": "西安市", "甘肃省": "兰州市", "青海省": "西宁市",
    "宁夏": "银川市", "新疆": "乌鲁木齐市", "香港特别行政区": "Hong Kong", "澳门特别行政区": "Macau", "台湾省": "Taipei",
}

# 按中文名对不上的：自治州、盟写首府，台湾、香港写英文名
ALIASES = {
    "德宏": "Mangshi", "怒江": "Liuku", "红河": "Mengzi", "西双版纳": "Jinghong", "迪庆": "Shangri-La",
    "锡林郭勒盟": "Xilinhot", "阿拉善盟": "Bayan Hot", "兴安盟": "Ulanhot", "延边": "Yanji", "凉山": "Xichang",
    "伊犁": "Yining", "克孜勒苏": "Artux", "博尔塔拉": "Bole", "巴音郭楞": "Korla", "湘西": "Jishou",
    "黔东南": "Kaili", "黔南": "Duyun", "黔西南": "Xingyi", "果洛": "Dawu", "海北": "Haiyan", "海南": "Qabqa",
    "海西": "Delingha", "黄南": "Rongwo", "甘孜": "Kangding", "阿坝": "Barkam", "甘南": "Hezuo", "临夏": "Linxia",
    "和田地区": "Hotan", "阿勒泰地区": "Altay", "大同市": "Datong", "辽阳市": "Liaoyang", "信阳市": "Xinyang",
    "本溪市": "Benxi", "儋州市": "Danzhou", "白沙黎族自治县": "Yacha",
    "Taichung County": "Taichung", "云林县": "Douliu", "南投县": "Nantou", "台东县": "Taitung City", "嘉义县": "Chiayi City",
    "嘉义市": "Chiayi City", "宜兰县": "Yilan", "屏东县": "Pingtung", "彰化县": "Changhua", "新竹县": "Zhubei",
    "桃园市": "Taoyuan City", "澎湖县": "Magong", "花莲县": "Hualien City", "苗栗县": "Miaoli", "金门县": "Jincheng",
    "高雄县": "Kaohsiung", "将军澳": "Tseung Kwan O", "湾仔区": "Wan Chai",
}

def find_cn(province, city):
    """中国的城市：名字（去掉“市”“地区”这些后缀也试）对上，而且在同一个省"""
    if province in SPECIAL:
        cc, adm = SPECIAL[province], None
    elif province in CN_PROVINCES:
        cc, adm = "CN", CN_PROVINCES[province]
    else:
        return None
    names = [ALIASES[city]] if city in ALIASES else []
    names.append(city)
    for suf in ("特别行政区", "自治州", "地区", "林区", "盟", "市", "县", "区"):
        if city.endswith(suf):
            names.append(city[: -len(suf)])
    names += [n + "市" for n in names]
    for n in names:
        cands = [r for r in by_name.get((cc, n), []) if adm is None or r[10] == adm]
        if cands:
            return best(cands)
    return None

def region_matches(r, region):
    a = admin1.get(f"{r[8]}.{r[10]}")
    return a is not None and region.lower() in (a[0].lower(), a[1].lower())

def find_foreign(cc, region, city):
    cands = by_name_lower.get((cc, city.lower()), [])
    if not cands:
        return None
    in_region = [r for r in cands if region != "0" and region_matches(r, region)]
    return best(in_region or cands)

def find_region(cc, region):
    """国外只知道州、省的：那一级里最大的城市"""
    codes = {k.split(".", 1)[1] for k, v in admin1.items() if k.startswith(cc + ".") and region.lower() in (v[0].lower(), v[1].lower())}
    cands = [r for r in cities if r[8] == cc and r[10] in codes]
    return best(cands) if cands else None

def find_country(cc):
    info = countries.get(cc)
    if not info:
        return None
    cands = by_name.get((cc, info[5]), [])
    if cands:
        return best(cands)
    cands = [r for r in cities if r[8] == cc]
    return best(cands) if cands else None

combos = set()
with open(f"{d}/ipv4_source.txt", encoding="utf-8") as f:
    for line in f:
        p = line.rstrip("\r\n").split("|")
        if len(p) >= 7:
            combos.add((p[6], p[2], p[3], p[4]))

out = {}
missing = collections.Counter()
for iso, country, province, city in sorted(combos):
    if iso in ("0", "") or country in ("0", "Reserved"):
        continue
    is_cn = iso == "CN" and country == "中国"
    if (country, "0", "0") not in out:
        cc = SPECIAL.get(province, "CN") if is_cn else iso
        r = find_country("CN" if is_cn else cc)
        if r:
            out[(country, "0", "0")] = r
    if province != "0" and (country, province, "0") not in out:
        if is_cn:
            r = find_cn(province, CAPITALS[province]) if province in CAPITALS else None
        else:
            r = find_region(iso, province)
        if r:
            out[(country, province, "0")] = r
    if city != "0" and (country, province, city) not in out:
        r = find_cn(province, city) if is_cn else find_foreign(iso, province, city)
        if r:
            out[(country, province, city)] = r
        else:
            missing["CN" if is_cn else "foreign"] += 1
            if is_cn:
                print("没找到", province, city, file=sys.stderr)

print("# 由 gen_coords.py 生成，坐标来自 GeoNames（CC-BY 4.0，https://www.geonames.org），地名来自 ip2region")
for (country, province, city), r in sorted(out.items()):
    print(f"{country}\t{province}\t{city}\t{float(r[4]):.2f}\t{float(r[5]):.2f}")
print(f"共 {len(out)} 条，城市没找到：{dict(missing)}", file=sys.stderr)
