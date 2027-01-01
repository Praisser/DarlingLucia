# Native Renderer Bridge Stragglers (`NEEDS-RUNTIME-TRACE`)

Every entry below remains safely on its verified `detour` / Classic path until
runtime register traces (or static disassembly with `pefile`/`capstone` /
`llvm-objdump`) confirm its full calling convention, struct offsets, and D3D12
barrier contract.

## Priority Group 1 — Descriptor Tables, Constants & Views (`DRAW_BIND_1A`)
| RVA | Role | Trace Fields to Capture |
|---|---|---|
| `0x4DB_D700` | `first_use` | `rcx`, `rdx`, `r8`, `r9`, return value |
| `0x4EC_C830` | `view` | descriptor record layout, resource VA |
| `0x4FD_2B50` | `table_view` | slot index, root table VA, SRV format |
| `0x4FD_2C60` | `table_unordered` | slot index, root table VA, UAV format |
| `0x4FD_2BF0` | `table_constants` | CBV address, size, byte alignment |
| `0x4E3_1BB0` | `table_bytes` | raw byte buffer offset & range |
| `0xF_9F00` | `material_room` | heap cursor, overflow fallback return |

## Priority Group 2 — Frame Layout, Segments, Labels & Waits (`STATE_RT_1B`)
| RVA | Role |
|---|---|
| `0x5_7300` | `segment_ends` |
| `0x4DA_9FC0` | `frame_segment_ends` |
| `0x504_03A0` | `list_splits` |
| `0x6C_6630` | `label` |
| `0x4ED_4670` | `label_word` |
| `0x248_4AD0` | `wait` |
| `0x9_4460` | `async_segment_ends` |
| `0x4FB_3B70` | `async_ends` |
| `0x7D_2150` | `async_label` |
| `0x248_FFD0` | `async_label_word` |
| `0x248_FF40` | `async_wait` |
| `0x248_46D0` | `frame_ends` |

## Priority Group 3 — Arenas, Paging & Dynamic Geometry (`COPY_BARRIER_2A`)
- `0x5C5_FF00` `frames_laid_out`, `0x247_AC20` `arena`, `0xCC_8170` `frames_shared_out`
- `0x49B0` `page`, `0x6_DC20` `created`, `0x4E8_ABE0` `unlocked`, `0x4FA_FDB0` `released`
- `0x9B_1CC0` `vertices_dented`, `0xF8_33E0` `vertices_edited`, `0x336_1680` `vertices_mixed`

## Priority Group 4 — RT / BVH Memory (`RT_COMPUTE_2B`)
- `0x7_5440` `memory`, `0xBF_AFB0` `memory_back`, `0x5B1_A6E0` `stretch`, `0x29_1A00` `of_file`, `0xBF_AEA0` `gone`

## Pending Title Guard Byte-Signature Verification (`SKIPPED-UNVERIFIED`)
Verify exact prologue bytes before enabling byte patches:
- `constant_heap` (`+0xf9f00`), `job_workers` (`+0x221_c381`), `fw_pool_guard` (`+0x524_7960`, `+0x267_7460`), `interior_pool_aabb` (`+0x50e_7329`), `body_late_helper` (`+0x4ba_e4f7`), `light_cache` (`+0x22_ccde`, `+0x570_97d1`), `hair_sun_shadow` (`+0x3B_10A5`).
