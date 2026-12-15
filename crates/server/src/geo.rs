//! IP 归属地：用 ip2region 的 xdb 库查设备外网 IP 在哪个城市，再按 geo/coords.tsv 换成经纬度，给桌面端的设备地图用。
//!
//! IP 库不打进程序（v4 的 11 MB、v6 的 37 MB），放在 `--geoip-dir` 目录里（默认程序旁边或数据目录），
//! 文件名 ip2region_v4.xdb、ip2region_v6.xdb，从 https://github.com/lionsoul2014/ip2region/tree/master/data 下载。
//! 没放就查不到，设备地图上只是没有位置，别的功能照常。

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;

use anyhow::{Context, Result, bail};
use p2pcli_core::rendezvous::GeoLoc;
use tracing::info;

/// 城市坐标表，见 geo/gen_coords.py
const COORDS: &str = include_str!("../geo/coords.tsv");

const HEADER_LEN: usize = 256;
const VECTOR_COLS: usize = 256;
const VECTOR_LEN: usize = 256 * 256 * 8;

/// 整个读进内存的一个 xdb 库（ip2region 第 3 版格式，IPv4、IPv6 各一个文件）
struct Xdb {
    data: Vec<u8>,
    /// 4 是 IPv4 库，16 是 IPv6 库
    ip_len: usize,
    ptr_len: usize,
}

impl Xdb {
    fn open(path: &Path) -> Result<Xdb> {
        let data = std::fs::read(path).with_context(|| format!("读 {} 失败", path.display()))?;
        Xdb::parse(data)
    }

    fn parse(data: Vec<u8>) -> Result<Xdb> {
        if data.len() < HEADER_LEN + VECTOR_LEN {
            bail!("IP 库太小，不像 xdb 文件");
        }
        let u16_at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]) as usize;
        if u16_at(0) != 3 {
            bail!("只认 ip2region 第 3 版的 xdb 格式，这个是第 {} 版", u16_at(0));
        }
        let ip_len = match u16_at(16) {
            4 => 4,
            6 => 16,
            v => bail!("IP 库里的 IP 版本不对：{v}"),
        };
        let ptr_len = u16_at(18);
        if ptr_len != 4 {
            bail!("IP 库的指针长度不对：{ptr_len}");
        }
        Ok(Xdb { data, ip_len, ptr_len })
    }

    fn u32_at(&self, o: usize) -> Option<usize> {
        Some(u32::from_le_bytes(self.data.get(o..o + 4)?.try_into().ok()?) as usize)
    }

    /// 查到的是“国家|省份|城市|运营商|国家代码”，查不到是 None
    fn search(&self, ip: IpAddr) -> Option<&str> {
        let bytes: Vec<u8> = match (ip, self.ip_len) {
            (IpAddr::V4(v4), 4) => v4.octets().to_vec(),
            (IpAddr::V6(v6), 16) => v6.octets().to_vec(),
            _ => return None,
        };
        let vi = HEADER_LEN + (bytes[0] as usize * VECTOR_COLS + bytes[1] as usize) * 8;
        let (start, end) = (self.u32_at(vi)?, self.u32_at(vi + 4)?);
        if start == 0 || end == 0 || end < start {
            return None;
        }
        // 段索引：起始 IP、结束 IP、数据长度（2 字节）、数据位置。IPv4 是小端存的，IPv6 是大端
        let seg = self.ip_len * 2 + 2 + self.ptr_len;
        let ip_at = |o: usize| -> Option<Vec<u8>> {
            let raw = self.data.get(o..o + self.ip_len)?;
            Some(if self.ip_len == 4 { raw.iter().rev().copied().collect() } else { raw.to_vec() })
        };
        let (mut lo, mut hi) = (0usize, (end - start) / seg);
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let o = start + mid * seg;
            if bytes < ip_at(o)? {
                hi = mid.checked_sub(1)?;
            } else if bytes > ip_at(o + self.ip_len)? {
                lo = mid + 1;
            } else {
                let d = o + self.ip_len * 2;
                let len = u16::from_le_bytes([*self.data.get(d)?, *self.data.get(d + 1)?]) as usize;
                let at = self.u32_at(d + 2)?;
                return std::str::from_utf8(self.data.get(at..at + len)?).ok();
            }
        }
        None
    }
}

pub struct Geo {
    v4: Option<Xdb>,
    v6: Option<Xdb>,
    /// (国家, 省份, 城市) → (纬度, 经度)；省份、城市不知道的写 "0"
    coords: HashMap<(String, String, String), (f64, f64)>,
}

impl Geo {
    /// 从目录里读 IP 库；一个都没有就是 None
    pub fn load(dir: &Path) -> Option<Geo> {
        let open = |name: &str| {
            let path = dir.join(name);
            if !path.is_file() {
                return None;
            }
            match Xdb::open(&path) {
                Ok(x) => Some(x),
                Err(e) => {
                    tracing::warn!("IP 库没读成：{e:#}");
                    None
                }
            }
        };
        let v4 = open("ip2region_v4.xdb");
        let v6 = open("ip2region_v6.xdb");
        if v4.is_none() && v6.is_none() {
            return None;
        }
        info!(dir = %dir.display(), ipv4 = v4.is_some(), ipv6 = v6.is_some(), "读了 IP 归属地库");
        Some(Geo { v4, v6, coords: parse_coords(COORDS) })
    }

    pub fn locate(&self, ip: IpAddr) -> Option<GeoLoc> {
        let ip = ip.to_canonical();
        if !is_public(ip) {
            return None;
        }
        let db = match ip {
            IpAddr::V4(_) => self.v4.as_ref(),
            IpAddr::V6(_) => self.v6.as_ref(),
        }?;
        self.resolve(db.search(ip)?)
    }

    /// “国家|省份|城市|运营商|国家代码”换成位置：城市找不到坐标退到省份，再退到国家
    fn resolve(&self, region: &str) -> Option<GeoLoc> {
        let parts: Vec<&str> = region.split('|').collect();
        let field = |i: usize| parts.get(i).map(|s| s.trim()).filter(|s| !s.is_empty() && *s != "0");
        let country = field(0).filter(|c| *c != "Reserved")?;
        let region = field(1);
        let city = field(2);
        let key = |r: Option<&str>, c: Option<&str>| (country.to_string(), r.unwrap_or("0").to_string(), c.unwrap_or("0").to_string());
        let (lat, lng) = [key(region, city), key(region, None), key(None, None)]
            .iter()
            .find_map(|k| self.coords.get(k).copied())?;
        Some(GeoLoc {
            country: country.to_string(),
            region: region.map(str::to_string),
            city: city.map(str::to_string),
            lat,
            lng,
        })
    }
}

fn parse_coords(text: &str) -> HashMap<(String, String, String), (f64, f64)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [country, region, city, lat, lng] = f.as_slice() else { return None };
            Some(((country.to_string(), region.to_string(), city.to_string()), (lat.parse().ok()?, lng.parse().ok()?)))
        })
        .collect()
}

/// 局域网、回环这些地址查不出位置，也不该查
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || v4.is_broadcast()
            // 100.64.0.0/10 运营商级 NAT
            || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)),
        IpAddr::V6(v6) => {
            let s = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geo() -> Geo {
        Geo { v4: None, v6: None, coords: parse_coords(COORDS) }
    }

    #[test]
    fn coords_table_covers_china_cities() {
        let g = geo();
        let hz = g.resolve("中国|浙江省|杭州市|中国电信|CN").unwrap();
        assert_eq!((hz.country.as_str(), hz.region.as_deref(), hz.city.as_deref()), ("中国", Some("浙江省"), Some("杭州市")));
        assert!((hz.lat - 30.29).abs() < 0.1 && (hz.lng - 120.16).abs() < 0.1);
        // 只到省的，落在省会
        let hk = g.resolve("中国|香港特别行政区|0|0|CN").unwrap();
        assert_eq!(hk.city, None);
        assert!((hk.lat - 22.28).abs() < 0.2);
        // 城市表里没有的，退到省
        let fallback = g.resolve("中国|浙江省|不存在市|0|CN").unwrap();
        assert_eq!((fallback.lat, fallback.lng), (hz.lat, hz.lng));
        // 国外的城市
        let la = g.resolve("United States|California|Los Angeles|0|US").unwrap();
        assert!((la.lat - 34.05).abs() < 0.1 && (la.lng + 118.24).abs() < 0.1);
        assert!(g.resolve("Reserved|Reserved|Reserved|0|0").is_none());
        assert!(g.resolve("0|0|0|0|0").is_none());
    }

    #[test]
    fn private_addresses_are_not_located() {
        for ip in ["192.168.1.2", "10.0.0.1", "127.0.0.1", "100.64.1.1", "fd00::1", "fe80::1", "::1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_public("1.0.1.5".parse().unwrap()));
        assert!(is_public("2408:8000::1".parse().unwrap()));
    }

    /// 真库在本机时（P2PCLI_TEST_XDB_DIR 指向放 xdb 的目录）对一遍原始数据里的几段
    #[test]
    fn real_xdb_lookups() {
        let Ok(dir) = std::env::var("P2PCLI_TEST_XDB_DIR") else { return };
        let geo = Geo::load(Path::new(&dir)).expect("目录里要有 xdb");
        let v4 = geo.v4.as_ref().unwrap();
        assert_eq!(v4.search("1.0.1.0".parse().unwrap()), Some("中国|福建省|福州市|中国电信|CN"));
        assert_eq!(v4.search("1.0.3.255".parse().unwrap()), Some("中国|福建省|福州市|中国电信|CN"));
        assert_eq!(v4.search("1.0.8.9".parse().unwrap()), Some("中国|广东省|广州市|中国电信|CN"));
        let loc = geo.locate("1.0.8.9".parse().unwrap()).unwrap();
        assert_eq!(loc.city.as_deref(), Some("广州市"));
        // 原始数据每 50 段对一次两头
        if let Ok(text) = std::fs::read_to_string(Path::new(&dir).join("ipv4_source.txt")) {
            for line in text.lines().step_by(50) {
                let mut f = line.trim_end_matches('\r').splitn(3, '|');
                let (a, b, want) = (f.next().unwrap(), f.next().unwrap(), f.next().unwrap());
                for ip in [a, b] {
                    assert_eq!(v4.search(ip.parse().unwrap()), Some(want), "{ip}");
                }
            }
        }
        if let Some(v6) = &geo.v6 {
            assert!(v6.search("240e::1".parse().unwrap()).is_some_and(|r| r.starts_with("中国")));
        }
    }
}
