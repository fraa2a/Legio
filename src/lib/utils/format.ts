import { get } from "svelte/store";
import { language, type Language } from "../i18n";

const byteUnits = ["KB", "MB", "GB", "TB"];
const byteFormats = new Map<string, Intl.NumberFormat>();
const relativeFormats = new Map<string, Intl.RelativeTimeFormat>();
const dateFormats = new Map<string, Intl.DateTimeFormat>();
const dateFields = { year: "numeric", month: "numeric", day: "numeric" } as const;
const dateTimeStyles = { dateStyle: "short", timeStyle: "short" } as const;

function cachedFormatter<T>(cache: Map<string, T>, locale: string, timeZone: string | null, optionsKey: string, create: () => T): T {
  const key = JSON.stringify([locale, timeZone, optionsKey]);
  const cached = cache.get(key);
  if (cached !== undefined) return cached;
  const formatter = create();
  if (cache.size >= 32) {
    const oldest = cache.keys().next();
    if (!oldest.done) cache.delete(oldest.value);
  }
  cache.set(key, formatter);
  return formatter;
}

function systemTimeZone(): string {
  const temporal = (globalThis as { Temporal?: { Now: { timeZoneId(): string } } }).Temporal;
  // Older runtimes need a fresh probe to observe system zone changes.
  return temporal?.Now.timeZoneId() ?? new Intl.DateTimeFormat().resolvedOptions().timeZone;
}

function dateOptionsKey(options: Intl.DateTimeFormatOptions): string | undefined {
  const prototype = Object.getPrototypeOf(options);
  if (prototype !== Object.prototype && prototype !== null) return;
  const entries: [string, string | boolean | number][] = [];
  for (const key of Object.getOwnPropertyNames(options).sort()) {
    const descriptor = Object.getOwnPropertyDescriptor(options, key);
    // Let Intl handle accessors, inherited options and values with custom coercion.
    if (!descriptor?.enumerable || !Object.hasOwn(descriptor, "value")) return;
    const value: unknown = descriptor.value;
    if (value === undefined) continue;
    if (typeof value !== "string" && typeof value !== "boolean" &&
      (typeof value !== "number" || !Number.isFinite(value))) return;
    entries.push([key, value]);
  }
  return JSON.stringify(entries);
}

function formatCachedDate(date: Date, locale: string, options: Intl.DateTimeFormatOptions, optionsKey: string): string {
  // The formatter uses the offset for the input instant, not the current offset.
  const timeZone = options.timeZone ?? systemTimeZone();
  return cachedFormatter(dateFormats, locale, timeZone, optionsKey,
    () => new Intl.DateTimeFormat(locale, options)).format(date);
}

// Follows the app language but keeps the system region (for example en-GB) when it speaks that language.
export function regionalLocale(selected: Language, preferences: readonly string[] = typeof navigator === "undefined" ? [] : navigator.languages): string {
  return preferences.find((tag) => tag.toLowerCase().split(/[-_]/)[0] === selected) ?? selected;
}

export function formatBytes(value: number, selected: Language = get(language)): string {
  if (value < 1024) return `${value} B`;
  let size = value / 1024;
  let unit = 0;
  while (size >= 1024 && unit < byteUnits.length - 1) {
    size /= 1024;
    unit += 1;
  }
  const locale = regionalLocale(selected);
  const format = cachedFormatter(byteFormats, locale, null, "one-fraction-digit",
    () => new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 }));
  return `${format.format(size)} ${byteUnits[unit]}`;
}

export function formatDate(value: string | number | Date, selected: Language = get(language), options?: Intl.DateTimeFormatOptions): string {
  const date = new Date(value);
  const locale = regionalLocale(selected);
  if (Number.isNaN(date.getTime())) return date.toLocaleDateString(locale, options);
  if (options === undefined) return formatCachedDate(date, locale, dateFields, "[]");
  const key = options === null ? undefined : dateOptionsKey(options);
  if (key === undefined || options.timeStyle !== undefined) return date.toLocaleDateString(locale, options);
  // Unlike the formatter constructor, toLocaleDateString adds date fields even if only time fields are supplied.
  const needsDateFields = options.weekday === undefined && options.year === undefined &&
    options.month === undefined && options.day === undefined && options.dateStyle === undefined;
  return formatCachedDate(date, locale, needsDateFields ? { ...options, ...dateFields } : options, key);
}

const relativeUnits: [Intl.RelativeTimeFormatUnit, number][] = [["day", 86400000], ["hour", 3600000], ["minute", 60000]];

// Times are epoch milliseconds; under a minute reads as "now".
export function formatRelativeTime(time: number, now: number, selected: Language = get(language)): string {
  const locale = regionalLocale(selected);
  const format = cachedFormatter(relativeFormats, locale, null, "auto",
    () => new Intl.RelativeTimeFormat(locale, { numeric: "auto" }));
  const elapsed = time - now;
  for (const [unit, size] of relativeUnits) {
    if (Math.abs(elapsed) >= size) return format.format(Math.trunc(elapsed / size), unit);
  }
  return format.format(0, "second");
}

// The backend reports cache freshness as epoch seconds.
export function formatDateTime(epochSeconds: number, selected: Language = get(language)): string {
  const date = new Date(epochSeconds * 1000);
  const locale = regionalLocale(selected);
  if (Number.isNaN(date.getTime())) return date.toLocaleString(locale, dateTimeStyles);
  return formatCachedDate(date, locale, dateTimeStyles, "short-date-time");
}
