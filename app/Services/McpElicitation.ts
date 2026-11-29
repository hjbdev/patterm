// MCP `elicitation/create` requests reach Integrated agents through Codex
// (mcpServer/elicitation/request) and Claude (control_request elicitation).
// Both carry the MCP form schema, a flat object of primitive properties, or a
// URL to open. This projects either into the shared form request the composer
// dock already renders, so a paused MCP tool is answerable instead of hanging.

type JsonRecord = Record<string, unknown>;

export interface ElicitationFormField {
  key: string;
  type: 'string' | 'number' | 'integer' | 'boolean' | 'multiselect' | 'external';
  title?: string;
  description?: string;
  required: boolean;
  options: Array<{ value: string; label: string }>;
  custom: boolean;
  customKey?: string;
  format?: string;
  minimum?: number;
  maximum?: number;
  minItems?: number;
  maxItems?: number;
  default?: unknown;
  when: [];
  url?: string;
}

export interface ElicitationForm {
  id: string;
  title: string;
  detail?: string;
  // Elicitations can be declined; the dock offers Decline alongside Submit.
  declinable: true;
  fields: ElicitationFormField[];
}

export interface ElicitationRequest {
  id: string;
  message: string;
  // A short permission-display heading; the message then becomes detail.
  title?: string | undefined;
  source?: string | undefined;
  mode?: string | undefined;
  schema?: unknown;
  url?: string | undefined;
  // Antigravity ask_question pairs optional `<key>_other` string properties
  // alongside choice fields. Keep this off for standard MCP/Claude/Codex forms.
  pairOtherFields?: boolean | undefined;
}

// Unsupported property shapes are dropped. A form whose every property was
// dropped still renders with its message, so it can be declined.
export function elicitationForm(request: ElicitationRequest): ElicitationForm {
  const heading = request.title?.trim() ? request.title.trim() : '';
  const detail = [heading ? request.message : '', request.source ? `Requested by ${request.source}` : ''].filter(Boolean).join('\n') || undefined;
  if (heading) request = { ...request, message: heading };
  if (request.mode === 'url' || (request.url && !request.schema)) {
    return {
      id: request.id,
      title: request.message || 'Open the link to continue',
      ...(detail ? { detail } : {}),
      declinable: true,
      fields: request.url ? [{ key: 'url', type: 'external', title: 'Link', required: false, options: [], custom: false, when: [], url: request.url }] : []
    };
  }
  const schema = record(request.schema);
  const required = new Set(Array.isArray(schema.required) ? schema.required.filter((key): key is string => typeof key === 'string') : []);
  const properties = record(schema.properties);
  const { otherKeys, pairs } = request.pairOtherFields === true
    ? pairedOtherFields(properties, required)
    : { otherKeys: new Set<string>(), pairs: new Map<string, string>() };
  const fields = Object.entries(properties).flatMap(([key, value]) => {
    if (otherKeys.has(key)) return [];
    const field = elicitationField(key, record(value), required.has(key));
    if (!field) return [];
    const customKey = pairs.get(key);
    return [customKey ? { ...field, custom: true, customKey } : field];
  });
  return { id: request.id, title: request.message || 'Input requested', ...(detail ? { detail } : {}), declinable: true, fields };
}

function pairedOtherFields(properties: JsonRecord, required: Set<string>): { otherKeys: Set<string>; pairs: Map<string, string> } {
  const otherKeys = new Set<string>();
  const pairs = new Map<string, string>();
  for (const [key, value] of Object.entries(properties)) {
    const candidate = `${key}_other`;
    if (required.has(key) || !Object.hasOwn(properties, candidate) || required.has(candidate)) continue;
    const field = elicitationField(key, record(value), required.has(key));
    if (!field || (field.type !== 'string' && field.type !== 'multiselect') || !field.options.length) continue;
    if (!isPairedOtherProperty(record(properties[candidate]))) continue;
    otherKeys.add(candidate);
    pairs.set(key, candidate);
  }
  return { otherKeys, pairs };
}

function isPairedOtherProperty(property: JsonRecord): boolean {
  if (property.type !== undefined && property.type !== 'string') return false;
  if (Array.isArray(property.enum) || Array.isArray(property.oneOf) || Array.isArray(property.anyOf)) return false;
  const title = typeof property.title === 'string' ? property.title.trim() : '';
  const description = typeof property.description === 'string' ? property.description.trim() : '';
  return /^other$/i.test(title) || /^optional free-form answer/i.test(description);
}

function elicitationField(key: string, property: JsonRecord, required: boolean): ElicitationFormField | null {
  const base = {
    key,
    required,
    custom: false,
    when: [] as [],
    ...(typeof property.title === 'string' && property.title ? { title: property.title } : {}),
    ...(typeof property.description === 'string' && property.description ? { description: property.description } : {}),
    ...(property.default !== undefined ? { default: property.default } : {})
  };
  const type = property.type;
  if (type === 'boolean') return { ...base, type: 'boolean', options: [] };
  if (type === 'number' || type === 'integer') {
    return {
      ...base,
      type,
      options: [],
      ...(finite(property.minimum) !== undefined ? { minimum: finite(property.minimum)! } : {}),
      ...(finite(property.maximum) !== undefined ? { maximum: finite(property.maximum)! } : {})
    };
  }
  if (type === 'array') {
    const items = record(property.items);
    const options = enumOptions(items.enum, undefined, items.anyOf ?? items.oneOf);
    if (!options.length) return null;
    return {
      ...base,
      type: 'multiselect',
      options,
      ...(finite(property.minItems) !== undefined ? { minItems: finite(property.minItems)! } : {}),
      ...(finite(property.maxItems) !== undefined ? { maxItems: finite(property.maxItems)! } : {})
    };
  }
  if (type === 'string' || type === undefined) {
    const options = enumOptions(property.enum, property.enumNames, property.oneOf ?? property.anyOf);
    return {
      ...base,
      type: 'string',
      options,
      ...(typeof property.format === 'string' ? { format: property.format } : {})
    };
  }
  return null;
}

function enumOptions(values: unknown, names: unknown, titled: unknown): Array<{ value: string; label: string }> {
  if (Array.isArray(titled)) {
    return titled.flatMap((option) => {
      const entry = record(option);
      return typeof entry.const === 'string' ? [{ value: entry.const, label: typeof entry.title === 'string' ? entry.title : entry.const }] : [];
    });
  }
  if (!Array.isArray(values)) return [];
  const labels = Array.isArray(names) ? names : [];
  return values.flatMap((value, index) => typeof value === 'string'
    ? [{ value, label: typeof labels[index] === 'string' ? labels[index] as string : value }]
    : []);
}

// MCP answers must match the schema's own types. The dock already produces
// native values; integers are re-checked because the editor accepts any number.
export function elicitationContent(form: ElicitationForm, answer: JsonRecord): JsonRecord | null {
  const content: JsonRecord = {};
  for (const field of form.fields) {
    if (field.type === 'external') continue;
    const value = answer[field.key];
    if (value === undefined) {
      if (field.customKey && typeof answer[field.customKey] === 'string') {
        const directCustom = answer[field.customKey]!.toString().trim();
        if (directCustom) {
          content[field.customKey] = directCustom;
          continue;
        }
      }
      if (field.required) throw new Error(`Answer "${field.title ?? field.key}" before submitting`);
      continue;
    }
    if (field.type === 'integer' && !Number.isInteger(value)) throw new Error(`"${field.title ?? field.key}" must be a whole number`);
    if (field.customKey) {
      const optionValues = new Set(field.options.map((option) => option.value));
      if (field.type === 'multiselect') {
        const selected = Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string' && item.length > 0) : [];
        const listed = selected.filter((item) => optionValues.has(item));
        const custom = selected.filter((item) => !optionValues.has(item));
        if (listed.length) content[field.key] = listed;
        if (custom.length) content[field.customKey] = custom.join(', ');
        if (field.required && !listed.length && !custom.length) throw new Error(`Answer "${field.title ?? field.key}" before submitting`);
        continue;
      }
      if (field.type === 'string') {
        const text = typeof value === 'string' ? value.trim() : '';
        if (!text) {
          if (field.required) throw new Error(`Answer "${field.title ?? field.key}" before submitting`);
          continue;
        }
        if (optionValues.has(value as string)) content[field.key] = value;
        else content[field.customKey] = text;
        continue;
      }
    }
    content[field.key] = value;
  }
  // URL elicitations carry no content on accept.
  return form.fields.some((field) => field.type !== 'external') ? content : null;
}

function finite(value: unknown): number | undefined {
  const number = typeof value === 'bigint' ? Number(value) : value;
  return typeof number === 'number' && Number.isFinite(number) ? number : undefined;
}

function record(value: unknown): JsonRecord {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as JsonRecord : {};
}
