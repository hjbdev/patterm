const ui = require("@rune/ui");
const patterm = require("patterm");

let activeTab = "overview";
let chosen = null;

const ARCH_DIAGRAM = [
  "flowchart LR",
  "  S[patterm-server :8787] -->|HTTP / WS JSON| UI[Shared patterm-ui crate]",
  "  S -->|v3 binary PTY| COMP[wgpu TerminalCompositor]",
  "  UI --> D[Linux Native Window]",
  "  UI --> W[WebAssembly WebGPU / WebGL2]",
  "  UI -.-> A[Future Android]",
].join("\n");

const METRIC_BARS = [
  { label: "Vue dist (uncompressed)", value: 1850 },
  { label: "Rune WASM raw", value: 4200 },
  { label: "Rune WASM gzip", value: 1380 },
  { label: "Rune WASM brotli", value: 980 },
];

function tabButton(id, label) {
  const active = activeTab === id;
  return ui.row(
    {
      key: `tab-${id}`,
      px: 10,
      py: 5,
      radius: 6,
      fill: active ? "accent" : "control-off",
      onPress() {
        activeTab = id;
      },
    },
    [
      ui.text(label, {
        size: 12,
        weight: active ? 600 : 500,
        color: active ? "#ffffff" : "text",
      }),
    ]
  );
}

function decisionButton(id, label, payload, variantColor) {
  const isPicked = chosen === id;
  return ui.row(
    {
      key: `dec-${id}`,
      px: 12,
      py: 7,
      radius: 7,
      fill: isPicked ? "accent" : "control-off",
      border: isPicked ? "accent" : variantColor,
      borderWidth: 1,
      onPress() {
        chosen = id;
        patterm.answer(id, label, payload);
      },
    },
    [
      ui.text(isPicked ? `✓ ${label}` : label, {
        size: 12,
        weight: 600,
        color: isPicked ? "#ffffff" : "text",
      }),
    ]
  );
}

module.exports = {
  render(_view) {
    return ui.col(
      {
        key: "figure-root",
        pad: 16,
        gap: 14,
        radius: 10,
        fill: "card",
        border: "card-border",
        borderWidth: 1,
        w: "100%",
      },
      [
        // Header row
        ui.row(
          {
            key: "fig-head",
            gap: 10,
            align: "center",
            justify: "between",
          },
          [
            ui.col({ gap: 3 }, [
              ui.text("Rune Frontend Rewrite — Phase 0 Interactive Figure", {
                size: 15,
                weight: 600,
                color: "text",
              }),
              ui.text(
                "Rendered inside sandboxed PsychoScript VM via @rune/ui + native rune-kit host nodes",
                { size: 12, color: "text-secondary" }
              ),
            ]),
            ui.row({ gap: 6 }, [
              ui.badge({ label: "@rune/ui", variant: "accent" }),
              ui.badge({ label: "WASM + Native", variant: "success" }),
            ]),
          ]
        ),

        // Interactive tab strip
        ui.row({ key: "fig-tabs", gap: 6 }, [
          tabButton("overview", "Overview"),
          tabButton("diagram", "Architecture"),
          tabButton("metrics", "Bundle Targets"),
        ]),

        // Tab content
        ...(activeTab === "overview"
          ? [
              ui.mermaid({
                key: "fig-mermaid-mini",
                src: ARCH_DIAGRAM,
              }),
              ui.col({ gap: 6 }, [
                ui.text("Target Footprint Comparison (KiB)", {
                  size: 12,
                  weight: 600,
                  color: "text",
                }),
                ui.barChart({
                  key: "fig-bars-overview",
                  label: "Bundle footprint comparison",
                  bars: METRIC_BARS,
                  horizontal: true,
                  unit: "KiB",
                }),
              ]),
              ui.row({ key: "fig-stats-row", gap: 10 }, [
                ui.col(
                  {
                    fill: "bg",
                    pad: 10,
                    radius: 8,
                    border: "card-border",
                    borderWidth: 1,
                    grow: 1,
                    gap: 4,
                  },
                  [
                    ui.text("Single Shared UI Crate", {
                      size: 12,
                      weight: 600,
                      color: "text",
                    }),
                    ui.text(
                      "100% shared state, views, Markdown, Diff, Terminal GPU compositor, and PsychoScript sandbox.",
                      { size: 11, color: "text-secondary", wrap: true }
                    ),
                  ]
                ),
                ui.col(
                  {
                    fill: "bg",
                    pad: 10,
                    radius: 8,
                    border: "card-border",
                    borderWidth: 1,
                    grow: 1,
                    gap: 4,
                  },
                  [
                    ui.text("Responsive Breakpoint", {
                      size: 12,
                      weight: 600,
                      color: "text",
                    }),
                    ui.text(
                      "< 640 pt switches smoothly to mobile drawer + safe-area bottom nav for phone testing.",
                      { size: 11, color: "text-secondary", wrap: true }
                    ),
                  ]
                ),
              ]),
            ]
          : []),

        ...(activeTab === "diagram"
          ? [
              ui.mermaid({
                key: "fig-mermaid-full",
                src: ARCH_DIAGRAM,
              }),
            ]
          : []),

        ...(activeTab === "metrics"
          ? [
              ui.col({ gap: 6 }, [
                ui.text("Estimated Compressed Footprint (KiB)", {
                  size: 12,
                  weight: 600,
                  color: "text",
                }),
                ui.barChart({
                  key: "fig-bars",
                  label: "Bundle footprint comparison",
                  bars: METRIC_BARS,
                  horizontal: true,
                  unit: "KiB",
                }),
              ]),
            ]
          : []),

        // Action row wired to patterm.answer()
        ui.row(
          {
            key: "fig-actions",
            gap: 8,
            align: "center",
          },
          [
            decisionButton(
              "approve_phase_1",
              "Approve Phase 1 Spike",
              { decision: "approve", target: "native+wasm" },
              "success"
            ),
            decisionButton(
              "request_changes",
              "Request Tweaks",
              { decision: "changes", area: "compositor" },
              "warning"
            ),
            decisionButton(
              "benchmark_mobile",
              "Test Phone over Tailscale",
              { decision: "tailscale_test", port: 8799 },
              "accent"
            ),
          ]
        ),
      ]
    );
  },
};
