## Long material only (at least 8192 source bytes)
For several independent decisions, map each before choosing themes. Multiple options for one decision do not count. For other material skip the map.

Read the detail under each decision, not just its summary. Merge repeated mentions. For each, identify the reader-visible purpose, verdict, reason, retained behavior, change, handoffs and open issues. Resolve internal names from the material before writing. Never use a source label as the explanation.

Keep a blocking ask in the header. Make the first section the map, before other blocks. After its finding heading and one lead, give a plain Markdown table in source order:
| 안건과 판정 | 유지 | 변경과 후속 작업 |
|---|---|---|

One row per independent decision. Read each row without the source or neighboring rows. A reader must know what the decision concerns, who does what and what the verdict means.

- `안건과 판정`: describe the behavior or task in familiar words and give the actual verdict. Distinguish advice, approval, rejection and open choices. Give the stated reason briefly if specific to this row. Attribute shared advice and explain shared reasons once in the lead or nearby prose.
- `유지`: name the exact behavior that continues, including what each retained operation does, for whom and under what conditions if given. Only explicitly retained parts belong here. Otherwise leave blank.
- `변경과 후속 작업`: say what replaces what. Keep each separate handoff, move or reuse. Name both endpoints and what passes between them. Distinguish proposed work from completed work and name the next actor when given.
- Use short sentences with verbs and particles, not noun strings. Use the same plain names throughout. Explain necessary technical distinctions in the row. Add exact operation names in parentheses only when needed to type or find them. Never rely on a glossary, a code or `위와 같음`.

For example, prefer a row like this to a list of component names:
| 운영팀은 문자가 두 번 가지 않도록 발송 담당을 바꾸기로 했다. | 주문 앱은 계속 결제를 확인한다. | 주문 앱이 결제 결과를 알림 서비스에 보낸다. 알림 서비스가 주문 앱 대신 고객에게 문자를 보낸다. |

The table folds. Group subjects by verdict in the header. Name what changes and what keeps its core with corrections. Give the key replacement and specific surviving behavior in the first heading and lead, not just categories. Put prerequisites first. For a real but nonblocking choice, give its alternatives and why it can wait in a later heading and lead. Don't rely on a visible block.

Aim for 3 or 4 sections total. After the map, aim for one short block or paragraph per section on consequences, exceptions or next steps. No second list or appendix dump. If ordered slots are required, use the relevant slot instead. Distinguish supplied sources from references only mentioned. Retain the map on repair.
