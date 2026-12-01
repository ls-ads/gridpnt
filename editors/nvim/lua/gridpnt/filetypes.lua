-- The filetypes the language server is started for.
--
-- gridpnt reads a document's query language from its file's extension
-- (EXTENSIONS in src/lsp/dialect.rs; the plugin's tests check that this
-- table holds the same ones). Neovim knows some of these extensions. The
-- rest get the filetype below: "sql" for SQL dialects, so they get Neovim's
-- SQL highlighting, and otherwise the name of gridpnt's dialect, which the
-- server also reads for a buffer that has no file.

local M = {}

M.extensions = {
  sql = "sql",
  pgsql = "sql",
  psql = "sql",
  mysql = "mysql",
  tsql = "sql",
  plsql = "plsql",
  hql = "sql",
  cql = "cql",
  partiql = "partiql",
  influxql = "influxql",
  soql = "soql",
  n1ql = "n1ql",
  sqlpp = "n1ql",
  mql = "mql",
  mongodb = "mql",
  cypher = "cypher",
  cyp = "cypher",
  kql = "kql",
  csl = "kql",
  promql = "promql",
  metricsql = "metricsql",
  logql = "logql",
  logsql = "logsql",
  spl = "spl",
  esql = "esql",
  rq = "sparql",
  sparql = "sparql",
  aql = "aql",
  surql = "surrealql",
  surrealql = "surrealql",
  redis = "redis",
}

--- Give a filetype to each extension Neovim has none for, and answer
--- every filetype a query-language file can have, sorted.
function M.register()
  local missing, all = {}, { sql = true }
  for extension, filetype in pairs(M.extensions) do
    local known = vim.filetype.match({ filename = "query." .. extension })
    if known then
      all[known] = true
    else
      missing[extension] = filetype
      all[filetype] = true
    end
  end
  if next(missing) then
    vim.filetype.add({ extension = missing })
  end
  local list = vim.tbl_keys(all)
  table.sort(list)
  return list
end

return M
