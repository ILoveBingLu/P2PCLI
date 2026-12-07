//! 在真机上看本机壁纸的小图拿不拿得到、用多久：cargo run -p p2pcli-screen --example wallpaper
//! 拿到的图写到临时目录里。Mac 上读壁纸路径要在主线程，这里正好就在主线程上跑
fn main() {
    for fresh in [false, true] {
        let start = std::time::Instant::now();
        match p2pcli_screen::wallpaper::thumbnail(fresh) {
            Some(thumb) => {
                let out = std::env::temp_dir().join("p2pcli-wallpaper.jpg");
                std::fs::write(&out, &thumb.jpeg).unwrap();
                println!("fresh={fresh} tag={} {} 字节，用时 {:?} -> {}", thumb.tag, thumb.jpeg.len(), start.elapsed(), out.display());
            }
            None => println!("fresh={fresh} 拿不到壁纸，用时 {:?}", start.elapsed()),
        }
    }
}
