# `.sce` 机制分类普查报告（自动生成）

> 由 `qa/sce_census.py` 生成（调用项目真实解析器 `assets/ai_coach_template/sce_parser.py`）。

- 扫描文件数：222
- 归档语料：7 / 本机语料：215
- 截断变异用例：49
- 断言失败：0

## 机制原型分布（六原型 + unknown）

| 原型 | 中文名 | 数量 |
| :--- | :--- | ---: |
| `static_micro` | 静态微调 | 48 |
| `static_wide` | 静态大角度甩枪 | 16 |
| `dynamic_clicking` | 动态点射 | 38 |
| `target_switching` | 多靶快速转火 | 30 |
| `reactive_tracking` | 高频折返反应跟枪 | 22 |
| `smooth_tracking` | 平滑稳态跟枪 | 65 |
| `unknown` | 未分类 | 3 |

## 机制标记分布

| 机制 | 数量 | 覆盖 |
| :--- | ---: | :--- |
| 静态点击 (`static_click`) | 64 | 1w2ts reload smallflicks larger.sce、1w2ts reload.sce、1w4ts Voltaic.sce… |
| 动态点击 (`dynamic_click`) | 38 | 1w2ts Pasu Perfected Goated.sce、1w3ts Pasu Perfected Micro Goated Larger 80%.sce、Amare Dynamic TAF Micro.sce… |
| 多靶转火 (`target_switching`) | 30 | Amare GarfMicroTS.sce、Berry TS Valorant Adapt.sce、Fisher Simulator.sce… |
| 无敌纯跟枪 (`invincible_tracking`) | 27 | Aimerz+ Week #7 - Suavetrack.sce、Air Angelic 4 Voltaic Easy 70%.sce、Air Voltaic Invincible 4 Easier.sce… |
| 负回血切换 (`negative_regen`) | 1 | AntiCentering Valorant.sce |
| 全自动快回血 (`auto_fast_regen`) | 5 | Amare GarfMicroTS.sce、Pokeball 5 Sphere Hipfire Extra Small.sce、Pokeball Frenzy Auto Small.sce… |
| 多武器 (`multi_weapon`) | 47 | 1w2ts reload smallflicks larger.sce、1w2ts reload.sce、1w4ts Voltaic.sce… |
| 限时 (`time_limited`) | 222 | 1w2ts Pasu Perfected Goated.sce、1w2ts reload smallflicks larger.sce、1w2ts reload.sce… |
| 一错即死 (`one_life`) | 2 | Pretty Mid Tracking apex.sce、eth FP OGG Micro 60.sce |
| 慢放 / 变速 (`slowmo`) | 43 | 1w3ts Pasu Perfected Micro Goated Larger 80%.sce、Aimerz+ Week #7 - Suavetrack.sce、Air Angelic 4 Voltaic Easy 70%.sce… |
