export function findSqlCharacter(sql: string, character: string): number {
  let index = 0;
  while (index < sql.length) {
    const next = skipSqlQuotedOrComment(sql, index);
    if (next !== index) {
      index = next;
      continue;
    }
    if (sql[index] === character) {
      return index;
    }
    index += 1;
  }
  return -1;
}

function skipSqlQuotedOrComment(sql: string, index: number): number {
  const quoted = skipSqlQuoted(sql, index, sql[index] ?? "");
  return quoted !== index ? quoted : skipSqlComment(sql, index);
}

function skipSqlQuoted(sql: string, index: number, quote: string): number {
  if (quote !== "'" && quote !== '"' && quote !== "`" && quote !== "[") {
    return index;
  }
  const closingQuote = quote === "[" ? "]" : quote;
  let cursor = index + 1;
  while (cursor < sql.length) {
    if (sql[cursor] !== closingQuote) {
      cursor += 1;
      continue;
    }
    if (quote !== "[" && sql[cursor + 1] === closingQuote) {
      cursor += 2;
      continue;
    }
    return cursor + 1;
  }
  return sql.length;
}

function skipSqlComment(sql: string, index: number): number {
  if (sql.startsWith("--", index)) {
    const newline = sql.indexOf("\n", index + 2);
    return newline === -1 ? sql.length : newline + 1;
  }
  if (sql.startsWith("/*", index)) {
    const close = sql.indexOf("*/", index + 2);
    return close === -1 ? sql.length : close + 2;
  }
  return index;
}
