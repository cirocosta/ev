# Report bugs from a session

Report unexpected behavior in ev without leaving your conversation. Each report captures the session evidence and starts a separate investigation in the background.

The investigator reviews the transcript. It does not execute reproduction steps or inspect missing files. [Read the reporting guide](https://example.com/guide) before sharing sensitive details.

## Setup

Install the GitHub CLI (`gh`) on the machine running the server. Authenticate with an account that can create issues in `cirocosta/ev`.

Use a **native session provider**. The report captures the session's provider and model settings; changing them afterward does not redirect an investigation already in progress.

## Submit a report

Describe what happened and what you expected instead.

```json
{
  "summary": "Completed output is missing",
  "expected": "The result appears in the next turn",
  "actual": "The result is empty"
}
```

> The investigation reviews recorded evidence. It does not execute reproduction steps or change files in your project.

### What to include

1. A short description of the unexpected behavior.
2. The result you expected to see.
3. The result you actually observed, including relevant error text.

Avoid including credentials, private customer data, or unrelated conversation history. Keep the report focused on one reproducible problem.

## Check progress

The initial result includes a `report_id`. Use it to check the investigation without starting a second report.

| Field | Meaning | Required |
| --- | --- | --- |
| `summary` | A concise description of the problem | Yes |
| `expected` | The behavior you wanted to observe | Yes |
| `actual` | What happened instead | Yes |
| `details` | Additional context from the session | No |

### Query the investigation

```json
{
  "action": "status",
  "report_id": "example-report"
}
```

## Keep the evidence useful

A good report distinguishes **observations** from *assumptions*. Include exact errors and describe the smallest sequence that reveals the issue.

- Keep the original tool output when possible.
- Explain which result was surprising.
  - A report can include nested context without losing its structure.
  - Use `report_id` to refer to the investigation.
- Check the final status before submitting the same report again.

---

### Nested technical reference

> A table inside a quote must respect its own reading space.
>
> - Required fields:
>
>   | Name | Description |
>   | --- | --- |
>   | `summary` | A concise description that wraps naturally inside a nested list and quote |
>   | `actual` | The observation, rather than an assumption about its cause |

#### Detailed guidance

The report should remain readable when the window is narrow. Long headings, lists, links, and inline `code` should wrap naturally without changing the original document.

##### Evidence boundaries

Only recorded evidence belongs in the investigation.

###### Final reminder

This document contains controlled sample content for visual verification.
