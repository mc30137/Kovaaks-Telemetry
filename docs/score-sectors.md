# 单局竞技表现 / Competitive score review

## 从哪里看

打开「历史记录 → 当前对局」，选择一场，查看 KPI 下方的得分走势图。跨局比较需要开启「混排官方历史」，并有可核验的同条件记录。

- **先看本局**：上方 S1/S2/S3 展示固定三分段。下方「纪录模式」以蓝色累计线和渐变标出历史同期最佳区间；切到「表现模式」时，黄＝局部得分低于此前同期平均，绿＝接近平均，紫＝高于平均。右轴的两条命中率可以分别勾选，也可以同时显示或都关闭。青色实线是**实时命中率**：近 3 秒实际命中数 ÷ 开火数，开局不足 3 秒用已有秒数；浅色虚线是**累计命中率**：从开局到该采样点的命中总数 ÷ 开火总数。默认只显示实时线，保留原来的隐藏设置。实线在相邻有效采样点之间圆滑连接，经过原点位、不超调，不代表测到了秒内数值。无开火、缺样或无法核验的边界不补线；全局射击计数无法对账时不猜累计值。悬停显示独立秒或合并采样的原始计数和所选指标。把鼠标移到真实记录的一秒，可看累计分数、命中和该段与历史的差值。
- **再看突破**：每局自动展示最多三项，不保证每局都有。看区间起止、时长、净得分和原纪录或 P95。这些结果不在曲线上添加区间背景；只有手动选中的 S1/S2/S3 会显示固定赛段范围。点击专项原有的击杀纪录与慢放在「查看击杀赛段详情」；没有可核验积分时，仍可单独显示已验证的击杀高光。
- **想核对数据**：展开「查看纪录来源与长期趋势」，可看各段成绩的来源日期、平均分与比较范围、历史最长纪录以及各项长期指标的样本和依据。没采到的数据不会按零分、零命中或没有进步处理。

## 三段理论与对比色

60 秒的挑战分成 [0,20)、[20,40)、[40,60)；其他支持的整秒时长按向下取整的 1/3、2/3 切分。对每段求真实积分增量（包括扣分），而非取该段终点的累计分。三段可来自三场不同的对局，不能把每 0.1 秒的击杀拼出一场不存在的成绩。

**赛前理论最佳**只使用选中局之前的每段最高分。例如此前两局分别为 20/10/20、5/20/5，赛前理论是 60，而实际最高只有 50；本局得 55，就比旧理论少 5 分。**截至本局的组合分**另行标注：如果本局打破段纪录，新组合可能再升高。首次记录能显示三个原始段分，但不会称作刷新历史。

颜色按**本局该段对同位置历史均值**判定，与另一局的全场领先或落后无关。接近平均带宽根据该段既往积分的幅度和原生计分精度取值，界面展示具体均值和 ±带宽；不是置信区间。少于三局历史不着比较色。

## 自由赛段：和谁比

**候选窗口可以自由找，历史对手不能换位置。** 比如选中局 23–37 秒，只和较早每局的 23–37 秒比较。对手在 0–14 秒或 39–53 秒得再高，也不计入这个窗口的纪录。每局对这个精确区间仅贡献一次净增量；扫描多个候选时，同一局的其他区间不会混入当前区间的分布。满足条件时优先选最长窗口；同长度优先提升更大者。仅打平不算刷新。

当前来源为逐秒分桶，只展示数据能证实的整秒半开区间。若想核对 23.5–37.8 秒，在没有足够精细且可比的原生计分证据时不插值、不四舍五入冒充该区间、不报告小数秒纪录。时间轴有缺口时不能声称跨越其间的逐秒持续表现。个别官方记录把两秒并进一个桶：仅对已完成、明确无暂停、官方分数和发数/命中数双来源对账、结束时钟可核验的秒末采样，允许用两端已知的累计分相减。例如开局第一桶在 1.97 秒时，可算 0–20 秒总分，但绝不会拆算 0–1 秒或 1–2 秒。一旦固定分段边界落在合并桶内，涉及该边界的两段都保持未知。连续缺多个桶、时间来源不明或对账失败不启用此补全。

| 显示 | 实际含义 |
| --- | --- |
| 历史赛段新纪录 | 超过此前所有可比对局在同一开始秒与结束秒之间的最高分。 |
| 近期赛段新纪录 | 只比近期有效记录；近期与全历史相同时，不重复报两遍。 |
| 卓越赛段 | 超过历史各局同一精确区间净得分的 P95，且通过跨长度校准，避免扫描许多长度后偶中一次也报喜。不等于刷新纪录。 |
| S1/S2/S3 赛段新纪录 | 刷新对应固定三分段的历史得分，只检查三个预先固定的边界，不是把全历史的不同位置拼成一段。 |
| 历史最长最佳赛段 | 折叠区的历史查询结果，可来自较早的一局，不代表正在看的本局刚刚刷新。 |

历史和近期纪录看整个同期区间的**净积分**是否超过旧最高分，并不声称其中每一秒都领先或整体水平有所提高。一次 1 秒爆发也可能创下真实的同期纪录。卓越赛段另有持续输出与多区间比较的防误报门槛；黄绿紫的段分、近期纪录及卓越区间都不借用别的位置。

近期目标局数为过去 28 天同条件有效局数折算成的一周量，限制在 20–100；最多回看 56 天，标注实际用到的局数。卓越赛段的同期 P95 使用所有完整覆盖**这个区间**的历史局；缺了开局数据但完整覆盖末段的记录，也参与末段 P95。额外的全场多区间校准另需至少 40 局全程完整历史。较大规模采用更保守的多区间校正，样本分辨力不足时可以完全不报。卓越门槛使用同期净分的秩分位数，并防止扫描许多窗口后的偶然命中；不是把多个重叠小窗当作独立历史样本。重叠很高的突破不会重复占据整页。

## 长期进步和瓶颈期

只在近期与此前两个**等量、互不重叠**的窗口之间比较；每组最少 20 局，比较窗口最远回看 112 天。需要冻结参照的指标，还要有两组之前的有效数据。P10/P90 为相邻秩之间的线性插值，与卓越赛段的 P95 秩统计用途不同。

| 指标 | 如何读 |
| --- | --- |
| 巅峰维持时间 | 对每个起点，分别用参照期**相同起止的 5 秒窗口**历史最高均速的 95% 作门槛，比较每局最长维持时长的中位数；容许短暂回落，不靠补采样延长。 |
| 得分下限 | 比较两组单局总分的 P10。上升表示发挥较差的那些局也更好。 |
| 得分离散度 | 比较 MAD（相对中位数的绝对偏差中位数）。均分明显下滑或标准差恶化，不称为更稳。 |
| 高分复现率 | 比较达到同一固定门槛（更早 PB 的 95%）的对局占比，不边测边换目标。 |
| 理论分兑现率 | 单局分数除以更早冻结的三段理论分，比较窗口中位数；超过 100% 是打破旧参照，不是错误。 |

只有幅度和五个时间分块的方向同时支持，才认定长期趋势；定期检查，持续的同一趋势不反复播报。长期指标的数字仍可展开查看，不必等到触发提示。

连续安静多局后才可能给一个固定赛段的改进目标：用此前独立样本的段分 P90 作参照，再用最近五局检查该段的大缺口是偶发还是持续。不会因为一局低于 P90 就批评。刷新旧纪录时，只有来源可核验才给出保持天数和中间挑战数，不包含创纪录与刷新当局。没有正的原纪录分母则不报百分比。这些统计只描述已核验的记录，不是账号在所有设备上打过的总局数。

## 数据边界

同场景及版本哈希、DPI/厘米每圈/FOV、点击或跟踪类型、固定倍速和时长预算必须可比。缺一个固定段的区间积分证据时，不显示它的本局值或颜色，不牵连其他已核验分段；三段来源凑不齐就不计算组合分。完整遥测须和官方 Stats.csv、.perf 强匹配；原生积分、逐秒增量之和和结算分要能对账。未知设置、重复时间戳、暂停、矛盾的结束证据或缺少计分源时不建立不可靠的纪录。官方历史本身仍可画有证据的趋势；只有击杀/命中并不等于已取得同样多的积分。历史最长、卓越、巅峰维持等带时间要求的指标还要核验逐秒覆盖。弱数据不妨碍继续看已有的真实成绩。

本地计算，不上传对局。选择旧对局，基准停在那一刻；随后导入的更晚对局不会变成它的过去。完整历史的统计取决于实际采集质量，缺少某类反馈不等于这项能力没有改善。

## English quick guide

In **History → Current run**, open a matched run and find its score chart under the KPIs. Enable the official-history overlay to include eligible linked records. The left axis is cumulative score. Two independent right-axis checkboxes select recent accuracy (solid cyan, on by default) and cumulative accuracy (light dashed, off by default). The former divides hits by shots over the last three elapsed seconds, or the available seconds at startup; the latter divides total hits by total shots since game start at a verified endpoint. Both are based on observed counts, not averages of percentages. The recent line visually rounds joins between adjacent measured points without overshoot; subsecond vertices are not measured values. Missing or unverifiable samples and no-fire seconds break the line; unaccounted-for shots disable the cumulative series. Hover shows raw counts and the selected values. Checked states are remembered; an existing hidden accuracy curve stays hidden. Record mode highlights a verified best aligned stint on the cumulative curve. Performance mode uses yellow, green and purple for below, near and above the prior average **over the same local time window**. The S1/S2/S3 cards remain fixed thirds. They are not three quantiles of the current score. Hover over an observed second to inspect it.

**Pre-run theoretical best** uses three earlier sector records; the updated composite including the viewed run is separate. Neither is a guaranteed single-run score. Candidate stints can start anywhere, but every earlier run contributes its net points only between the **identical start and end**. A 14-second burst elsewhere is not a comparison for seconds 23–37. Second-bucket recordings cannot establish a 23.5–37.8s result; the UI never interpolates fractional boundaries. A run missing its opening seconds can still contribute to a fully observed later interval’s P95. The separate multiple-window calibration needs at least 40 fully observed historical runs. Up to three distinct results can appear, including genuine recent records or exceptional stints. Achievement cards do not initiate plot selections; only clicking S1/S2/S3 marks a fixed sector. **Record sources and long-term trends** shows sources, sample sizes and frozen references. **Inspect kill-sector details** opens the independent legacy click view when available.

Missing timing, settings, official scoring events or sufficient peers can rule out a comparison. For a reconciled sparse export, a whole sector can be known even when one native tick covers two seconds; no score is invented for a boundary inside that tick. A blank result is not a zero or a decline. Turn to the five long-term measures for supported changes in sustained peak pace, score floor, stability, repeatability and theoretical conversion.
