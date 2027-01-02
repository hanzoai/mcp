<div dir="rtl">

<p align="center"><img src=".github/hero.svg" alt="Hanzo MCP" width="880"></p>

<p align="center"><a href="README.md">English</a> · <strong>العربية</strong></p>

# Hanzo MCP

[![Open in Hanzo](https://hanzo.app/badges/open-in-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=open) [![Edit with Hanzo](https://hanzo.app/badges/edit-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=edit) [![Deploy with Hanzo](https://hanzo.app/badges/deploy-with-hanzo.svg)](https://hanzo.app/dev/open?repo=github.com/hanzoai/mcp&ref=main&action=deploy)

[![npm](https://img.shields.io/npm/v/hanzo?color=blue&label=hanzo)](https://www.npmjs.com/package/hanzo)
[![Protocol](https://img.shields.io/badge/MCP%20Protocol-2025--06--18-purple.svg)](https://modelcontextprotocol.io)
[![License](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)
[![Gateway](https://img.shields.io/badge/API-api.hanzo.ai-orange.svg)](https://api.hanzo.ai)

خادم **بروتوكول سياق النموذج (Model Context Protocol - MCP)** الرسمي لوكلاء البرمجة، وسير العمل المستقل، وتنسيق الأدوات.

يوفر الخادم أكثر من 260 قدرة مدمجة في أدوات عالية الكفاءة موجهة بالإجراءات عبر **stdio** أو **HTTP/SSE** (`hanzo mcp -t sse`)، بالإضافة إلى تكامل أصلي مع محرك الحوكمة واتخاذ القرار **Kai Agent Governance & Decision Engine**.

---

## Install

تثبيت واحد يعمل على جميع أنظمة التشغيل (بما في ذلك Windows):

```bash
npm i -g hanzo                      # or, on macOS/Linux: curl -fsSL https://hanzo.sh | sh
hanzo auth login                    # sign in
```

يقوم الأمر `npm i -g hanzo` بتثبيت مشغّل خفيف. يتم تنزيل كل ملف ثنائي أصلي مبني بلغة Rust عند الاستخدام الأول والتحقق من بصمة SHA-256 الخاصة به:

| Command | What it runs |
| :--- | :--- |
| `hanzo mcp` | خادم MCP هذا (ثنائي Rust الأصلي `hanzo-mcp`) عبر stdio؛ ويوفر الأمر `hanzo mcp -t sse` خدمة HTTP/SSE |
| `hanzo dev` | وكيل [Hanzo Dev](https://github.com/hanzoai/dev) مع إرفاق هذا الخادم افتراضياً |
| `hanzo engine serve <model>` | الاستدلال المحلي ([Hanzo Engine](https://github.com/hanzoai/engine)) |
| `hanzo` | جلسة برمجة تفاعلية |

لا يتطلب الخادم الأصلي الأمر الفرعي `serve` (مع قبول `hanzo mcp serve` للتوافق).

## Client Configuration

لا يلزم تثبيت أي شيء مسبقاً: يقوم الأمر `npx -y hanzo mcp` بجلب المشغّل والخادم تلقائياً.

### 1. Claude Code

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp
claude mcp list
```

### 2. Codex

```bash
codex mcp add hanzo -- npx -y hanzo mcp
```

### 3. Hanzo Dev (`hanzo dev`)

يرفق [Hanzo Dev](https://github.com/hanzoai/dev) ([dev.chat](https://dev.chat)) هذا الخادم بشكل افتراضي:

```bash
hanzo dev
```

### 4. Cursor

ثبّت تلقائياً باستخدام `npx -y @hanzo/mcp install --cursor`، أو أضف الإعداد إلى `~/.cursor/mcp.json` (أو `.cursor/mcp.json` داخل المشروع):

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 5. Windsurf

ثبّت تلقائياً باستخدام `npx -y @hanzo/mcp install --windsurf`، أو أضف الإعداد إلى `~/.codeium/windsurf/mcp_config.json`:

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 6. Gemini CLI

ثبّت تلقائياً باستخدام `npx -y @hanzo/mcp install --gemini`، أو أضف الإعداد إلى `~/.gemini/settings.json`:

```json
{
  "mcpServers": {
    "hanzo": {
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

### 7. VS Code

ثبّت تلقائياً باستخدام `npx -y @hanzo/mcp install --vscode`، أو أضف الإعداد إلى ملف `mcp.json` للمستخدم أو `.vscode/mcp.json` في مساحة العمل:

```json
{
  "servers": {
    "hanzo": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "hanzo", "mcp"]
    }
  }
}
```

بمجرد تشغيل `hanzo auth login`، يستخدم الخادم بيانات الاعتماد تلك تلقائياً؛ لا تضبط `HANZO_API_KEY` داخل كتلة `env` إلا إذا أردت تجاوزها.

### 8. Over Streamable HTTP / Hosted Endpoint

لنشر Streamable HTTP محلياً أو عن بُعد (`https://api.hanzo.ai/v1/mcp` أو خادم محلي):

```bash
hanzo mcp -t sse --port 3333
# or with the TypeScript server (@hanzo/mcp):
npx -y @hanzo/mcp serve --transport http --port 3333
```

يتوفر فحص الحالة عبر `GET /health` ويتم تقديم طلبات JSON-RPC عبر `POST /` أو `POST /v1/mcp`.

### 9. Choosing tools

يتم إرسال مخطط كل أداة يعرضها الخادم إلى النموذج في كل دورة محادثة. يُنصح بتفعيل الأدوات التي تحتاجها فقط:

```bash
claude mcp add --scope user hanzo -- npx -y hanzo mcp --tools fs,code,exec
```

شغّل `hanzo mcp --help` لعرض جميع الخيارات المتاحة (`--project-dir`، `--transport`، `--port`، `--tools`).

---

## Tool Catalog

تتطابق أسماء الأدوات ومخططات الإجراءات في جميع بيئات التشغيل؛ يحتوي ملف [LLM.md](LLM.md) على جدول المطابقة التفصيلي لكل أداة:

| Group | Tools | Description |
| :--- | :--- | :--- |
| **core** | `fs`, `exec`, `code`, `git`, `fetch`, `workspace`, `ui` | قراءة وكتابة الملفات، تنفيذ أوامر الصدفة، تعديل الشيفرة عبر AST، عمليات Git، طلبات HTTP، ومكونات واجهة المستخدم. |
| **optional** | `think`, `memory`, `hanzo`, `plan`, `tasks`, `mode`, `gimp` | مسودات التفكير المتسلسل، الذاكرة الدلالية، توجيه موارد Hanzo Cloud، تنسيق المهام، وأدوات اللوحة. |
| **code intelligence** | `code_search`, `code_context`, `code_ask`, `code_index` | البحث المتجهي الكثيف في الشيفرة، استعلام فهرس الرموز، وتحليل الرسم البياني للسياق. |
| **tracker** | `tracker_boards`, `tracker_issues`, `tracker_create`, `tracker_update` | إدارة عناصر العمل الهندسية المرئية وتتبع حالة الجلسات المباشرة على `hanzo.app`. |
| **coding** | `coding` (`start`, `progress`, `changes`, `artifacts`, `tree`, `blob`, `steer`, `merge`, `stop`) | جلسات برمجة مستقلة: تستقبل مستودعاً ومهمة، وتُخرج فرعاً مدفوعاً وطلب سحب (Pull Request) عند اكتمال العمل (بيئة Rust). |
| **kai (governance)** | `kai_decide`, `kai_choice`, `kai_score`, `kai_noul`, `kai_tool_select`, `kai_next_action`, `kai_command_guard`, `kai_injection_screen`, `kai_extract`, `kai_log_triage`, `kai_recover`, `kai_agent_step` | تقييم السياسات المهيكل، قياس اتساق السلوك، حراسة الأوامر، والتعافي من الأعطال. يتضمن الخادم الأصلي أداة `kai_decide`، بينما تتوفر بقية الأدوات في خادم TypeScript أدناه. |

### The `hanzo` Cloud Dispatcher

تمنح أداة `hanzo` الموحدة الوكلاء إمكانية الوصول إلى أكثر من 2,400 نقطة نهاية عبر منصة Hanzo Cloud:
- `resource`: يحدد النظام الفرعي (مثل `ai`، `studio`، `models`، `graph`، `iam`، `kms`، `billing`، `chain`، `network`).
- `action`: يحدد العملية المطلوبة. الاستدعاء بدون تحديد `action` يعرض قائمة العمليات المتاحة.
- `args`: المعاملات الممررة إلى العملية.

```json
{
  "resource": "ai",
  "action": "aiFrameGenerate",
  "args": {
    "model": "iro",
    "prompt": "A white canvas with a soft dot-grid, one dark rounded terminal showing a small diff, thin black contour lines flowing out of it, monochrome",
    "headline": "Describe the change.",
    "accent": "Dev ships it.",
    "layout": "split-left",
    "theme": "light"
  }
}
```

تتيح التعديلات اللاحقة (`aiFrameEdit` على `/v1/frame/edits`) إعادة تصميم النصوص، أو تبديل السمات (`light`، `glass`، `dark`)، أو تغيير تموضع اللوحات (`split-left`، `split-right`، `center-stack`)، أو تعديل الطبقات القابلة للتركيب `layers` خلال ~15 مللي ثانية دون تكلفة انتشار عند تمرير `background_b64`، أو إعادة توليد الخلفية (`qwen-image-edit`، `iro`) عند ضبط `edit_background: true`.

### Kai Decision Primitives & Local Acceleration

تطرح أدوات Kai أسئلة مهيكلة على نموذج القرار في Hanzo (`POST /v1/decisions` على `https://api.hanzo.ai` أو نسخة محلية عبر `LOCAL_KAI_URL=http://127.0.0.1:8080`) وتُرجع احتمالات معايرة ومبررات تدقيق:
تتوفر `kai_decide` في الخادم الأصلي، بينما يتم تقديم الأدوات الأخرى أدناه عبر خادم TypeScript.

- `kai_choice`: قرار تصنيفي متعدد الفئات يطابق معايير السياسة.
- `kai_score`: تقييم ترتيبي وتقدير لمستوى الثقة.
- `kai_noul`: يقيّم احتمالية صحة عبارة سلوكية معينة.
- `kai_command_guard`: فحص الأوامر قبل التنفيذ (ALLOW أو ASK أو DENY).
- `kai_injection_screen`: حاجز حماية ضد حقن المطالبات وكسر القيود.
- `kai_decide`: تقييم دفعي لما يصل إلى 100 سؤال في استدعاء واحد.

راجع [cookbook](cookbook/README.md) للاطلاع على أكثر من 15 وصفة جاهزة للتشغيل.

---

## TypeScript server (`@hanzo/mcp`)

يُتاح وقت تشغيل TypeScript عبر الحزمة [`@hanzo/mcp`](https://www.npmjs.com/package/@hanzo/mcp) (يتطلب Node 18+) لمن يرغب في استخدامه مباشرة، مثل تشغيل أدوات الحوكمة `kai_*` المستخدمة في [cookbook](cookbook/README.md): `npx -y @hanzo/mcp serve`. يمكن استعراض الخيارات الخاصة به (`--core-only`، `--disable-tools <names>`، `--enable-ui`، `--enable-desktop`، `--full-surface`) عبر الأمر `npx -y @hanzo/mcp serve --help`.

---

## Sibling Implementations

- **Python**: الحزمة [`hanzo-mcp`](https://pypi.org/project/hanzo-mcp/) على PyPI، المبنية من المستودع [`hanzoai/python-sdk`](https://github.com/hanzoai/python-sdk).
- **Rust**: الخادم الأصلي موجود في مجلد [`rust/`](rust) داخل هذا المستودع (`hanzo mcp`)؛ بينما تتوفر مكتبة عميل MCP الأصلية في [`hanzo-rs/sdk`](https://github.com/hanzo-rs/sdk).
- **Go**: مزود MCP عالي الإنتاجية ضمن [`hanzo-go/sdk`](https://github.com/hanzo-go/sdk).

---

## Development & Testing

```bash
pnpm install
pnpm build
pnpm smoke    # runs smoke integration over stdio: initialize, tools/call, resources
```

---

## Company & Leadership

يقود شركة Hanzo AI كل من الرئيسة التنفيذية (CEO) **Antje Worring** والمدير التقني (CTO) **Zach Kelling**.

- **Antje Worring**: الرئيسة التنفيذية ([LinkedIn](https://www.linkedin.com/in/antje-worring/) · [GitHub: zooqueen](https://github.com/zooqueen)) — القيادة المؤسسية، العمليات، شراكات النظام البيئي، والتنفيذ الاستراتيجي.
- **Zach Kelling**: المدير التقني ([LinkedIn](https://www.linkedin.com/in/zeekay/) · [GitHub: zeekay](https://github.com/zeekay)) — البنية التأسيسية، الهندسة، الأنظمة، والنماذج مفتوحة المصدر.
- **الموقع**: San Francisco, CA
- **الاستفسارات**: [dev@hanzo.ai](mailto:dev@hanzo.ai) · [support@hanzo.ai](mailto:support@hanzo.ai)

---

## License

MIT — راجع [LICENSE](LICENSE).


### Share a browser page through a private MCP tunnel

شغّل عميل النفق بنفس حساب مستخدم نظام التشغيل الذي يعمل به امتداد متصفح Hanzo. اضبط أمر stdio الخاص به على الملف الثنائي الأصلي لـ MCP مع تمرير معرّف المتصفح ومعرّف علامة التبويب وعنوان URL الدقيق الذي تريد مشاركته:

```sh
hanzo-mcp share --browser browser/device/chrome-1234 --tab tab-42 --url 'https://example.com/'
```

استخدم الإجراءين `browsers` و `tabs` في أداة `browser` المحلية للعثور على تلك المعرّفات. يعرض النفق أداة واحدة فقط هي `read_shared_page`، والتي يمكنها قراءة علامة تبويب Chrome المحددة طالما أنها تعرض عنوان URL المعتمد. أوقف النفق لإنهاء الوصول. يمكن لأي شخص مخوّل باستخدام النفق قراءة الصفحة المشتركة.

في ChatGPT، اختر النفق عند إضافة خادم MCP مخصص. اتبع [دليل إعداد نفق MCP الآمن من OpenAI](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) لإنشاء النفق وتقييد الوصول إليه.

</div>
