# Questions about code: `2026-12-26-questions`

Written by `agent_eval.py report`; do not edit. What the arms and the two rules are: [evals/agent/README.md](../../README.md#questions-about-code-and-the-prompt-hook-218).

- 2026-12-26, `claude-sonnet-5-6`, effort medium, Claude Code 2.1.358, myc 0.3.2 at `f986e7f`
- 25 questions, 74 sessions, USD 3.38 in total (CLI estimate); 0 ended without an answer

## The setup, over all questions

| Mean per question | `none` | `C` | difference or ratio [95 % interval] |
|---|---:|---:|---:|
| Labelled symbols named | 88 % | 96 % | +8 pp [+1 pp, +18 pp] |
| Answers that name at least one | 96 % | 100 % | +4 pp [+0 pp, +12 pp] |
| Cost (USD, CLI estimate) | 0.047 | 0.054 | 1.13× [1.01×, 1.32×] |
| Input tokens (incl. cache) | 44,278 | 55,278 | 1.25× [1.07×, 1.43×] |
| Output tokens | 1,495 | 1,685 | 1.13× [1.03×, 1.20×] |
| Model calls | 3.4 | 3.1 | 0.93× [0.79×, 1.06×] |
| Tool calls | 3.5 | 2.2 | 0.64× [0.51×, 0.75×] |
| Wall time (s) | 12.1 | 15.4 | 1.28× [1.09×, 1.52×] |

**Rule 1: costs more.**

## The prompt hook, over the 8 questions it answers with source

| Mean per question | `C` without the hook | `none` | `C` | difference or ratio [95 % interval] |
|---|---:|---:|---:|---:|
| Labelled symbols named | 95 % | 90 % | 100 % | +5 pp [+0 pp, +12 pp] |
| Answers that name at least one | 100 % | 100 % | 100 % | +0 pp [+0 pp, +0 pp] |
| Cost (USD, CLI estimate) | 0.035 | 0.037 | 0.036 | 1.03× [0.89×, 1.23×] |
| Input tokens (incl. cache) | 38,974 | 28,028 | 26,937 | 0.69× [0.58×, 0.83×] |
| Output tokens | 1,189 | 1,072 | 1,073 | 0.90× [0.78×, 1.05×] |
| Model calls | 2.8 | 2.9 | 1.8 | 0.62× [0.52×, 0.74×] |
| Tool calls | 1.9 | 2.5 | 1.0 | 0.52× [0.28×, 0.76×] |
| Wall time (s) | 13.9 | 9.0 | 12.3 | 0.89× [0.76×, 0.97×] |

**Rule 2: only on request.** The last column compares `C` with `C` without the hook.

## Every question

Labelled symbols named, cost in USD and model calls, per session.

| Question | Repository | `none` | `C` | `C` without the hook |
|---|---|---:|---:|---:|
| where is the Content-Length header set for an outgoing request body? | requests | 2/2 · 0.025 · 3 | 2/2 · 0.028 · 1; 2/2 · 0.024 · 1 | 2/2 · 0.031 · 2; 2/2 · 0.023 · 2 |
| what exception is raised when a response body is not valid JSON? | requests | 2/2 · 0.013 · 2 | 2/2 · 0.021 · 1; 2/2 · 0.030 · 2 | 2/2 · 0.023 · 2; 2/2 · 0.014 · 2 |
| how is the text encoding guessed when Content-Type has no charset? | requests | 3/3 · 0.059 · 3 | 3/3 · 0.048 · 2; 3/3 · 0.040 · 2 | 3/3 · 0.047 · 4; 3/3 · 0.042 · 4 |
| where does the session pick up REQUESTS_CA_BUNDLE from the environment? | requests | 1/1 · 0.026 · 2 | 1/1 · 0.034 · 2 | – |
| which URL goes on the request line when sending through an HTTP proxy? | requests | 1/1 · 0.008 · 1 | 1/1 · 0.032 · 2 | – |
| where does importing requests assert supported urllib3 and chardet versions? | requests | 1/1 · 0.022 · 3 | 1/1 · 0.027 · 3 | – |
| how proxies are configured, selected and bypassed? | requests | 4/8 · 0.192 · 9 | 6/8 · 0.215 · 13 | – |
| how redirects are followed and the request rewritten between hops? | requests | 5/7 · 0.183 · 9 | 5/7 · 0.169 · 9 | – |
| how is the right error handler chosen for a raised exception? | flask | 1/1 · 0.055 · 3 | 1/1 · 0.058 · 3 | – |
| where do after-request functions run and the session get saved? | flask | 1/1 · 0.025 · 3 | 1/1 · 0.034 · 3 | – |
| where are context processors run to fill template variables before rendering? | flask | 1/2 · 0.024 · 3 | 2/2 · 0.027 · 1; 2/2 · 0.023 · 1 | 1/2 · 0.021 · 2; 2/2 · 0.032 · 3 |
| how async def view functions are run under a sync WSGI worker? | flask | 2/2 · 0.035 · 3 | 2/2 · 0.052 · 2; 2/2 · 0.046 · 2 | 2/2 · 0.043 · 4; 2/2 · 0.024 · 3 |
| where is the maximum allowed request body size determined? | flask | 1/1 · 0.032 · 3 | 1/1 · 0.032 · 2; 1/1 · 0.029 · 2 | 1/1 · 0.028 · 3; 1/1 · 0.022 · 3 |
| where does the router match a request path and capture wildcard parameters? | gin | 1/1 · 0.039 · 3 | 1/1 · 0.053 · 3 | – |
| how does a request with an extra trailing slash get redirected? | gin | 2/2 · 0.032 · 3 | 2/2 · 0.047 · 3; 2/2 · 0.039 · 2 | 2/2 · 0.054 · 3; 2/2 · 0.033 · 2 |
| how are Context objects pooled and reset between requests? | gin | 3/3 · 0.050 · 3 | 3/3 · 0.052 · 3 | – |
| how is the real client IP worked out behind trusted proxies? | gin | 2/3 · 0.077 · 3 | 3/3 · 0.047 · 2; 3/3 · 0.049 · 2 | 2/3 · 0.068 · 3; 3/3 · 0.059 · 3 |
| why is no stack trace logged when the client connection is broken? | gin | 0/1 · 0.034 · 3 | 1/1 · 0.030 · 2 | – |
| how is the listen port chosen when Run is called without an address? | gin | 1/1 · 0.015 · 2 | 1/1 · 0.062 · 2 | – |
| how are HEAD requests answered when only a GET route exists? | hono | 1/1 · 0.027 · 3 | 1/1 · 0.037 · 2 | – |
| how do headers set by middleware survive when the response object is replaced? | hono | 1/1 · 0.077 · 4 | 1/1 · 0.071 · 5 | – |
| how does the default app decide which router to use? | hono | 2/2 · 0.036 · 3 | 2/2 · 0.064 · 4 | – |
| when does the server reply 304 Not Modified instead of the body? | hono | 1/2 · 0.029 · 3 | 1/2 · 0.045 · 3 | – |
| how is a server-sent event message formatted before it is written? | hono | 1/1 · 0.023 · 3 | 1/1 · 0.026 · 2 | – |
| how are dotted form field names like user.name turned into nested objects? | hono | 2/2 · 0.044 · 4 | 2/2 · 0.043 · 3 | – |
