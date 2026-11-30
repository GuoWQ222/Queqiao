/*
 * JSON both ways with the core: commands built as Android's JSONObject builds them ({"login": {...}}), events read
 * field by field (the core's events are objects of known shape; anything missing reads as empty).
 */

export type JsonValue = string | number | boolean | Json | JsonArray | null;
export type JsonArray = Array<string | number | boolean | Json>;

/** A JSON object built field by field. */
export class Json {
  private parts: Array<string> = [];

  put(key: string, value: JsonValue): Json {
    this.parts.push(JSON.stringify(key) + ':' + Json.encode(value));
    return this;
  }

  toString(): string {
    return '{' + this.parts.join(',') + '}';
  }

  static encode(value: JsonValue): string {
    if (value === null) {
      return 'null';
    }
    if (value instanceof Json) {
      return value.toString();
    }
    if (Array.isArray(value)) {
      const items: Array<string> = [];
      for (const item of value as JsonArray) {
        items.push(Json.encode(item));
      }
      return '[' + items.join(',') + ']';
    }
    return JSON.stringify(value);
  }

  /** {"name": body}. */
  static of(name: string, body: JsonValue): string {
    return new Json().put(name, body).toString();
  }
}

/** A parsed JSON object: its fields read by type (missing or of another type: empty, 0, false). */
export class Fields {
  readonly raw: Record<string, Object>;

  constructor(raw: Object | null | undefined) {
    this.raw = (raw === null || raw === undefined || typeof raw !== 'object' || Array.isArray(raw)) ?
      new Map<string, Object>() as Object as Record<string, Object> : raw as Record<string, Object>;
  }

  static parse(text: string): Fields | null {
    try {
      return new Fields(JSON.parse(text) as Object);
    } catch (e) {
      return null;
    }
  }

  has(key: string): boolean {
    const value: Object | undefined = this.raw[key];
    return value !== undefined;
  }

  isNull(key: string): boolean {
    const value: Object | undefined | null = this.raw[key];
    return value === undefined || value === null;
  }

  str(key: string, fallback: string = ''): string {
    const value: Object | undefined = this.raw[key];
    return typeof value === 'string' ? value as string : fallback;
  }

  num(key: string, fallback: number = 0): number {
    const value: Object | undefined = this.raw[key];
    return typeof value === 'number' ? value as number : fallback;
  }

  /** A number, or null when missing or null (the core's optional figures). */
  numOrNull(key: string): number | null {
    const value: Object | undefined = this.raw[key];
    return typeof value === 'number' ? value as number : null;
  }

  bool(key: string, fallback: boolean = false): boolean {
    const value: Object | undefined = this.raw[key];
    return typeof value === 'boolean' ? value as boolean : fallback;
  }

  obj(key: string): Fields {
    return new Fields(this.raw[key]);
  }

  /** The objects of an array field. */
  list(key: string): Array<Fields> {
    const value: Object | undefined = this.raw[key];
    const out: Array<Fields> = [];
    if (Array.isArray(value)) {
      for (const item of value as Array<Object>) {
        out.push(new Fields(item));
      }
    }
    return out;
  }

  /** The length of an array field (0 when not an array). */
  count(key: string): number {
    const value: Object | undefined = this.raw[key];
    return Array.isArray(value) ? (value as Array<Object>).length : 0;
  }
}
