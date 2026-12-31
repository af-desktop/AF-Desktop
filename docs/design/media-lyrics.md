# 媒体与歌词

- 来源注册表统一身份、别名、过滤和选择键。SMTC 会话与独立适配器并列。媒体命令、快照和设置使用同一允许策略。选择切换、撤销和快照失效后丢弃迟到结果。
- 保留手动选择、自动跟随、后来居上与指定应用优先。切歌或补充控制能力不修改会话的发现顺序。网易云普通歌单与私人 FM 分开识别。酷狗读取基于可识别的布局版本，来源不匹配时隔离封面、歌词和命令能力。
- 本地歌词优先。有反证的低置信候选让位，仅缺佐证的候选在在线结果明显更强时让位。解析、解码、信息行过滤和归一化在服务层完成。区分短暂失败和已确认无歌词。
- 本地搜索只遍历用户指定的目录，隔离不可读项和损坏文件，跳过子目录重解析点。文件名和内嵌标签各自评分，综合证据后区分有佐证、仅标题与有反证。QQ 简中译文优先于繁中译文，网易云伴随文件可作为回退。 [WPF 本地匹配基线](https://github.com/af-desktop/AF-Desktop/blob/5e661f2d/tests/AFMediaBar.Layout.Tests/Lyrics/LocalFileLyricsProviderTests.cs)
- 快照与时间轴独立于呈现。切曲取消旧请求，设置、清缓存和剪枝按所有者更新代际。播放器或在线提供器故障进入有界回退，重试语义以基线用例确认。
- 验证包含可重放选择和歌词夹具、真实播放器、断网/超时、缓存恢复及退出。竖向无词时显示元数据，逐字高亮使用归一化时间轴。
- 明文歌词按内容识别。QRC XML 保留正文属性的原始换行，YRC JSON 仅在整段有效时解包。包装无可用正文时扫描原载荷一次，正文、译文和音译共用回退。逐字时间夹在所属行内，KRC 时间相对行起，QRC 兼容整行使用相对时间的载荷。 [Lyricify 格式说明](https://docs.lyricify.app/lyrics/guide/)
- KRC 二进制容器按 `krc1` 识别，解压到有界缓冲区后再解析。损坏或超限返回错误，纯文本仍按内容识别。 [Lyricify KRC 解码依据](https://github.com/WXRIW/Lyricify-Lyrics-Helper/blob/master/Lyricify.Lyrics.Helper/Decrypter/Krc/Decrypter.cs)
- KRC 内嵌译文按文件行序对应，音译按有正文的行对应。无效槽位留给外部伴随文件，匹配完成后再排序。 [KRC 内嵌行序参考](https://github.com/chenmozhijin/LDDC/blob/main/LDDC/core/parser/krc.py)
- 加密 QRC 支持十六进制文本和带 QMC1 文件头的缓存。QRC 的密码块按 Lyricify 0.2.0 兼容约定处理，zlib 解压复用 KRC 的 1 MiB 上限。 [WPF 缓存解码与测试基线](https://github.com/af-desktop/AF-Desktop/blob/5e661f2d/tests/AFMediaBar.Layout.Tests/Lyrics/LocalFileLyricsProviderTests.cs) · [DES 置换参考](https://csrc.nist.gov/pubs/fips/46-3/final)
- TTML 按命名空间识别，先验证 XML 与嵌套深度，再交给离线解析器。背景人声以独立时间轴行保留，内嵌译文和音译优先于外部伴随文件。 [Lyrics Helper TTML 解析器](https://github.com/ChouChiu/Lyrics-Helper)
- 信息行占比超过一半时保留署名兜底。明确纯音乐标记与仅署名同时出现时，默认只显示提示行，开启只显示标题时返回确认无歌词。直接正文或临时占位都会阻止确认，普通「暂无歌词」只作为占位丢弃。

原行为依据见 [AF 媒体接入](https://github.com/af-desktop/AF-Desktop/blob/5e661f2d/docs/media-adapters.md) 与 [媒体和歌词约束](https://github.com/af-desktop/AF-Desktop/blob/5e661f2d/docs/design/media-lyrics.md)。
