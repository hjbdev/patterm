import type { GetUsageSummaryAction } from '../Actions/UsageActions';
import type { McpCallContext, McpToolRegistry } from './ToolRegistry';

// Usage covers every project, so only callers with workspace scope (the
// assistant and workspace routines) see it. Patterm's own pages call it directly.
export function registerUsageTools(registry: McpToolRegistry, summary: GetUsageSummaryAction, unavailable: (context: McpCallContext) => string | null) {
  registry.register(
    {
      name: 'usage_summary',
      namespace: 'usage',
      description: 'Summarise token usage from imported transcripts and the newest harness quota windows, with the threads that used each window.',
      changes: [],
      unavailable,
      usageNotes: [
        'limits[].history.attribution ranks the threads (root conversations, with their subagents and Codex reviews) that used each quota window, in points of the window. Use it to answer what burned a quota.',
        'Attribution is an estimate: quotas are account-wide and move in whole 1% steps, so each rise is shared across the usage since the rise before it, weighted by API price. Mixed-model intervals can be misattributed.',
        'unseenPercent is usage with nothing in Patterm history behind it, such as a provider\'s own apps. Codex auto-review checks are free and appear as freeResponses.',
        'Claude windows have sparse readings, so their figures are coarser. OpenCode GPT models are assumed to use the ChatGPT account. Fast tiers use quota faster than their API price suggests.'
      ],
      inputSchema: {
        type: 'object',
        properties: {
          days: { type: 'integer', enum: [1, 7, 30, 90] },
          detail: { type: 'boolean', description: 'Include each window\'s readings, previous window and cumulative thread shares for charts. Defaults to false.' }
        }
      }
    },
    (args) => summary.execute(args)
  );
}
