# office20 切窗与停手补测

每场保留原网络与前 12 秒动作，末 4 秒改为切窗 0.5 秒、静止 3.5 秒。原 20 场拖动与其他正式结果保持独立。按 companions.csv 的 parent_hash 关联，不将补测计入原场通过数。

同一批输出按 60 Hz 的 16 个显示相位投影。static 检查全部静止段，post_switch_static 单列切窗后 3.5 秒的结果。完整门禁还包含滚动稳态、打字、画质和严格逐项回归。旧版归档不记录 temporal 开关，两版运行命令见 baseline.log 与 candidate.log。

基线 `98a4470c342ea6c07c428c08ea153a5b886dea65`，候选 `7455f524a5a893b015b4c4bcbd5895e6e7321c1f`。

正式清单齐全。

| 指标 | 通过 | 失败 | 缺证据 |
|---|---:|---:|---:|
| strict | 0 | 20 | 0 |
| steady | 0 | 20 | 0 |
| motion | 0 | 20 | 0 |
| dynamic_quality | 14 | 6 | 0 |
| same_source | 6 | 14 | 1 |
| static | 2 | 18 | 0 |
| switch | 3 | 17 | 0 |
| typing | 0 | 20 | 0 |
| post_switch_static | 6 | 14 | 0 |

完整门禁 fail，共 0/20 场通过。缺证据与失败可重叠。
