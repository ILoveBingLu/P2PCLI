import { useEffect, useState } from "react";
import { Footer, Nav } from "../components/Nav";
import { useLang } from "../lib/lang";
import { latestRelease, starCount, starTotal } from "../lib/github";
import { AiMarquee } from "./Ais";
import { Cli } from "./CliSection";
import { Connect } from "./Connect";
import { Download } from "./Download";
import { Features } from "./Features";
import { Hero } from "./Hero";
import { Mobile } from "./Mobile";
import { OpenSource } from "./OpenSource";
import { bakedStable, buildFromRelease, detectPlatform, type Build, type Platform } from "./downloads";

/** 官网首页：首屏 → 认得的 AI → 功能 → 手机 → 怎么连 → 命令行 → 下载 → 开源 */
export function Home() {
  const [stars, setStars] = useState<string | null>(null);
  const [starN, setStarN] = useState<number | null>(null);
  const [stable, setStable] = useState<Build>(bakedStable);
  const [platform, setPlatform] = useState<Platform | null>(null);
  const lang = useLang();

  useEffect(() => {
    document.title = lang === "zh-CN" ? "P2PCLI — 两台电脑，一根线" : "P2PCLI — Two computers. One wire.";
  }, [lang]);
  useEffect(() => {
    starCount().then(setStars).catch(() => {});
    starTotal().then(setStarN).catch(() => {});
    latestRelease()
      .then((rel) => {
        if (/^v\d+\.\d+\.\d+$/.test(rel.tag_name)) setStable(buildFromRelease(rel));
      })
      .catch(() => {});
    detectPlatform().then(setPlatform).catch(() => {});
  }, []);

  return (
    <>
      <Nav page="home" stars={stars} />
      <main>
        <Hero stable={stable} platform={platform} />
        <AiMarquee />
        <Features />
        <Mobile />
        <Connect />
        <Cli />
        <Download stable={stable} platform={platform} />
        <OpenSource stars={starN} />
      </main>
      <Footer page="home" />
    </>
  );
}
