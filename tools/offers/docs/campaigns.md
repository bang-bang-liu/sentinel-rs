# 活动目录与查询参数

0.1.2 增加 Team 一个月免费资格查询。所有活动都使用 GET `https://chatgpt.com/backend-api/promo_campaign/check_coupon`，认证使用所选账号已有的 Bearer access_token。

| 活动 | coupon | is_coupon_from_query_param |
| --- | --- | --- |
| Plus 免费 1 个月 | `plus-1-month-free` | `true` |
| Plus 半价 1 个月 | `plus-1-month-50-pct-off` | `true` |
| Plus 半价 2 个月 | `plus-2-months-50-pct-off` | `true` |
| Plus 半价 3 个月 | `plus-3-months-50-pct-off` | `true` |
| Team 免费 1 个月 | `team-1-month-free` | `false` |

## 开源实现核对

核对日期：2026-12-03。以下是公开源码中的具体请求写法，不是官方接口规范，也不能证明不同取值在所有账号上等价。

- [nabilfp/gpt-protocol-reg 的 check-team-promo.py](https://github.com/nabilfp/gpt-protocol-reg/blob/dfe5a36ec85ec570ca492df1d3741ed6a5e60e09/src/check-team-promo.py)：Team 资格预检 GET 明确传入 `coupon=team-1-month-free` 和 `is_coupon_from_query_param=false`。
- [wujiangcai/UPI 的 ce.py](https://github.com/wujiangcai/UPI/blob/25d7bd5d128b4a276bb2d40af1b632c7716a2396/ce.py)：Plus 免费资格 GET 使用 `true`；其结算 POST 使用 `false`。查询参数与结算请求中的同名字段不能混作同一依据。
- [yang-sanmu/chatgpt-account-keeper 的 promoEligibility.js](https://github.com/yang-sanmu/chatgpt-account-keeper/blob/main/src/promoEligibility.js)：原有 Plus 活动及保守资格解析的参考实现，历史来源见 `design.md`。

本工具采用 Team 专用查询的 `false`，保留既有 Plus 查询的 `true`。只参考请求格式，没有复制或执行这些项目的注册、结算、兑换或支付逻辑。

## 结果与历史记录

只有 HTTP 200、响应 coupon 与请求一致，且 state 明确为 `eligible` 或 `not_eligible` 时才形成资格结论。offline、未知响应、认证失败、限流和网络失败保留为 unknown。不能从其他活动的结果推断 Team 资格。

API 新增账号字段 `team_trial`、统计字段 `team_eligible` 以及 `filter=team`；原来的 `free_trial` / `free_eligible` / `filter=free` 仍专指 Plus 免费。待确认统计包含 Team 未知结果。CSV / JSON 导出按实际任务记录包含 Team，旧任务保持四项。

结果库 schema 仍为 v1，无需迁移或改写历史记录。任务账号数按实际不同账号计数，兼容单项、四项与五项活动任务。账号令牌、管理口令、代理凭据和上游原文不进入 API、导出、源码或发布验证记录。


## 0.1.3 按活动发起检测

面板的“检测活动”与账号资格筛选独立。默认 Team 免费 1 个月，可选择其他单项或全部五项；“检测所选账号”和“检测全部账号”均使用该选择。任务运行时禁止切换活动选择或再次提交；任务记录、进度和导出只包含该任务实际选择的活动。

创建任务 API 接受 `coupons` 数组，例如：

```json
{"scope":"selected","account_ids":[123,456],"coupons":["team-1-month-free"]}
```

账号 ID 为示例。`scope=all` 表示全部账号，仍只查 `coupons` 中的活动。数组必须非空、无重复且全部来自上方活动目录；不接受任意 URL 或其他 coupon。为兼容旧调用方，省略 `coupons` 时仍检测全部五项；显式空数组、null 或错误类型不会回退到全部活动。面板始终显式发送选择。CLI check 行为保持默认五项。

任务 API 新增 `coupons`，从实际检查记录推导，历史任务也可正确展示。账号 API 的 `checks` 改为每个活动各自的最近一次尝试，未选中的活动沿用自己的原记录；`latest_task_id` 仍表示该账号最新批次。`last_confirmed` 只作历史参考，本活动的新任务处于 pending/running 或结果为 unknown 时，不回退使用旧的明确资格。页面逐活动显示时间，并对不属于最新批次的记录标记“此前”。
