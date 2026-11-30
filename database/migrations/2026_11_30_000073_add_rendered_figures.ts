import type { Migration } from '../../app/Database/Migration';

export default {
  name: '2026_11_30_000073_add_rendered_figures',
  up(schema) {
    // Content-addressed copies of validated html_render payloads so figures
    // rendered through code-mode execute (or truncated in history) still draw.
    schema.sql(`create table rendered_figures (
      sha256 text primary key,
      payload_json text not null,
      created_at text not null
    )`);
  },
  down(schema) {
    schema.sql('drop table rendered_figures');
  }
} satisfies Migration;
