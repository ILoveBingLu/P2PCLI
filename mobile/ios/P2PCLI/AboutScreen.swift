import SwiftUI

private let repoURL = "https://github.com/ILoveBingLu/P2PCLI"
private let siteURL = "https://www.p2pcli.cn"

/// 设置 → 关于：头图（logo、版本、一句话介绍）、官网和文档、开源项目、本机的版本和公钥
struct AboutScreen: View {
    @Environment(Core.self) private var core
    let v: SettingsView

    var body: some View {
        Form {
            // 头图：整行去掉列表底色，自己画一张带光晕的圆角卡片
            Section {
                AboutHero(version: v.appVersion)
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
            }

            Section(t("了解 P2PCLI")) {
                LinkRow(title: t("官网"), icon: "lucide.globe", url: siteURL, detail: "www.p2pcli.cn")
                LinkRow(title: t("使用说明"), icon: "lucide.book-open", url: siteURL + "/docs?doc=usage")
                LinkRow(title: t("更新日志"), icon: "lucide.scroll-text", url: siteURL + "/changelog")
                LinkRow(title: t("隐私政策"), icon: "lucide.lock-keyhole", url: siteURL + "/privacy/")
            }

            Section {
                // GitHub 的 mark 是满幅的，lucide 四周留了边：画小一点，看着一样大
                LinkRow(title: t("GitHub 项目"), icon: "brand.github", iconSize: 16, url: repoURL)
                LinkRow(title: t("反馈问题"), icon: "lucide.bug", url: repoURL + "/issues")
                LinkRow(title: t("版本发布"), icon: "lucide.package", url: repoURL + "/releases")
            } header: {
                Text(t("开源项目"))
            } footer: {
                Text(t("项目开源，觉得好用欢迎点个 Star，遇到问题也可以直接提。"))
            }

            Section(t("本设备")) {
                LabeledContent {
                    Text(v.appVersion ?? t("未知")).monospacedDigit().foregroundStyle(Hero.muted)
                } label: {
                    Label { Text(t("版本")) } icon: { Icon("tag", size: 18).foregroundStyle(Hero.foreground) }
                }
                Button {
                    UIPasteboard.general.string = v.endpointId
                    core.notify(t("公钥已复制"))
                } label: {
                    LabeledContent {
                        HStack(spacing: 6) {
                            Text(String(v.endpointId.prefix(10)) + "…" + String(v.endpointId.suffix(6)))
                                .font(.system(size: 13, design: .monospaced))
                            Icon("copy", size: 15)
                        }
                        .foregroundStyle(Hero.muted)
                    } label: {
                        Label {
                            Text(t("本机公钥"))
                        } icon: {
                            Icon("key-round", size: 18)
                        }
                        .foregroundStyle(Hero.foreground)
                    }
                }
            }

            // 页脚：技术栈和版权，居中两行小字
            Section {
                VStack(spacing: 4) {
                    Text("Rust × iroh × SwiftUI")
                    Text(t("© 2026 ILoveBingLu · MIT 开源协议"))
                }
                .font(.caption)
                .foregroundStyle(Hero.muted)
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity)
                .listRowBackground(Color.clear)
            }
        }
        .navigationTitle(t("关于"))
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// 关于页顶上的卡片：logo、名字、版本、一句话，背后角落两团 logo 颜色的淡光晕（和桌面关于面板一样）
private struct AboutHero: View {
    let version: String?

    var body: some View {
        VStack(spacing: 18) {
            VStack(spacing: 10) {
                Image("logo").resizable().frame(width: 76, height: 76)
                    .shadow(color: .black.opacity(0.35), radius: 12, y: 6)
                    .accessibilityHidden(true)
                Text("P2PCLI")
                    .font(.system(size: 26, weight: .bold))
                    .foregroundStyle(Hero.foreground)
                    .accessibilityAddTraits(.isHeader)
                if let version {
                    Text("v" + version)
                        .font(.system(size: 12, weight: .medium).monospacedDigit())
                        .foregroundStyle(Hero.muted)
                        .padding(.horizontal, 9).padding(.vertical, 3)
                        .background(Capsule().fill(Hero.tile))
                }
                Text(t("点对点远程终端"))
                    .font(.subheadline)
                    .foregroundStyle(Hero.muted)
            }
            Text(t("扫码或输入设备码，就能在手机上用另一台电脑的终端。Claude Code、Codex 这类命令行 AI 直接用那台电脑上的账号和环境运行。"))
                .font(.footnote)
                .foregroundStyle(Hero.muted)
                .multilineTextAlignment(.center)
                .lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 320)
        }
        .padding(.horizontal, 20)
        .padding(.top, 28)
        .padding(.bottom, 24)
        .frame(maxWidth: .infinity)
        .background {
            // 光晕只在角落淡淡透出来，不抢文字
            ZStack {
                Hero.surface
                Circle().fill(Color(hex: 0x34D399).opacity(0.18))
                    .frame(width: 220, height: 220)
                    .blur(radius: 60)
                    .offset(x: -110, y: -110)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                Circle().fill(Color(hex: 0x60A5FA).opacity(0.16))
                    .frame(width: 240, height: 240)
                    .blur(radius: 64)
                    .offset(x: 110, y: 120)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
            }
            .accessibilityHidden(true)
        }
        .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 22, style: .continuous).strokeBorder(Color.white.opacity(0.06), lineWidth: 0.5)
        }
    }
}

/// 外链一行：左边图标，右边可选的灰字和外链图标；点了用系统浏览器打开
private struct LinkRow: View {
    let title: String
    let icon: String
    var iconSize: CGFloat = 18
    let url: String
    var detail: String? = nil

    var body: some View {
        if let link = URL(string: url) {
            Link(destination: link) {
                HStack(spacing: 8) {
                    // 不指定颜色的话，链接里的文字和图标会被画成主题蓝；和设置页的行一样用白色
                    Label {
                        Text(title)
                    } icon: {
                        Image(icon).resizable().scaledToFit().frame(width: iconSize, height: iconSize)
                            .frame(width: 18, height: 18)
                    }
                    .foregroundStyle(Hero.foreground)
                    Spacer()
                    if let detail {
                        Text(detail).font(.subheadline).foregroundStyle(Hero.muted).lineLimit(1)
                    }
                    Icon("square-arrow-out-up-right", size: 16).foregroundStyle(Hero.muted)
                }
            }
        }
    }
}
