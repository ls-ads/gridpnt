-- gridpnt itself, running in a terminal window that this Neovim opened when
-- a statement had no gridpnt to go to.
--
-- Closing the window does not stop gridpnt: it keeps its connection and
-- keeps listening, and its window comes back when a statement you run
-- reaches it. Quitting gridpnt (`q`) closes the window for good.

local config = require("gridpnt.config")

local M = {}

-- The panes opened here, by connection name: { buf, job, connection, cmd,
-- cwd, exited, code }. cmd and cwd say how gridpnt was started and code how
-- it ended, for working out why a pane shows nothing.
local panes = {}

--- Start `cmd` as a terminal in the current buffer. Neovim 0.11 replaced
--- termopen() with jobstart(..., { term = true }).
local function start_terminal(cmd, opts)
  if vim.fn.has("nvim-0.11") == 1 then
    return vim.fn.jobstart(cmd, vim.tbl_extend("force", opts, { term = true }))
  end
  return vim.fn.termopen(cmd, opts)
end

--- Show `buf` in a new window laid out as the `pane` option says.
local function show(buf, title)
  local layout = config.options.pane
  if layout == "float" then
    local columns, lines = vim.o.columns, vim.o.lines - vim.o.cmdheight
    local width = math.max(math.floor(columns * 0.8), math.min(columns - 2, 60))
    local height = math.max(math.floor(lines * 0.8), math.min(lines - 2, 12))
    return vim.api.nvim_open_win(buf, true, {
      relative = "editor",
      width = width,
      height = height,
      row = math.max(math.floor((lines - height) / 2) - 1, 0),
      col = math.max(math.floor((columns - width) / 2) - 1, 0),
      style = "minimal",
      border = "rounded",
      title = " " .. title .. " ",
      title_pos = "center",
    })
  end
  local open = { split = "botright split", vsplit = "botright vsplit", tab = "tab split" }
  vim.cmd(open[layout])
  local win = vim.api.nvim_get_current_win()
  vim.api.nvim_win_set_buf(win, buf)
  return win
end

--- Close every window showing `buf`, then the buffer.
local function close(buf)
  for _, win in ipairs(vim.fn.win_findbuf(buf)) do
    pcall(vim.api.nvim_win_close, win, true)
  end
  if vim.api.nvim_buf_is_valid(buf) then
    pcall(vim.api.nvim_buf_delete, buf, { force = true })
  end
end

--- What to open for `connection`: its name, or for the file the server was
--- started with (which the server calls by its file name) the file itself.
local function target_for(connection)
  local target = config.options.target
  if target and vim.fs.basename(target) == connection then
    return target
  end
  return connection
end

--- The pane for `connection` while its gridpnt runs. With no connection,
--- the one pane there is, if there is exactly one.
function M.find(connection)
  if connection then
    return panes[connection]
  end
  local only
  for _, pane in pairs(panes) do
    if only then
      return nil
    end
    only = pane
  end
  return only
end

--- Whether the pane's gridpnt is still running.
function M.running(pane)
  return not pane.exited
end

--- Open gridpnt for `connection` in a terminal window, in terminal mode so
--- keys go to gridpnt. Answers the pane, or nil if gridpnt could not start.
function M.open(connection)
  local cmd = vim.list_extend(vim.deepcopy(config.options.cmd), { target_for(connection) })
  local buf = vim.api.nvim_create_buf(false, true)
  show(buf, "gridpnt " .. connection)
  -- The terminal starts in Neovim's working directory, as it is now that
  -- the new window is the current one.
  local pane = { buf = buf, connection = connection, cmd = cmd, cwd = vim.uv.cwd(), exited = false }
  local started, job = pcall(start_terminal, cmd, {
    on_exit = function(_, code)
      pane.exited = true
      pane.code = code
      if panes[connection] == pane then
        panes[connection] = nil
      end
      -- After a normal quit the window has nothing more to show; after a
      -- failure it keeps gridpnt's message on screen.
      if code == 0 then
        vim.schedule(function()
          close(buf)
        end)
      end
    end,
  })
  if not started or job <= 0 then
    close(buf)
    vim.notify("gridpnt: could not start " .. table.concat(cmd, " "), vim.log.levels.ERROR)
    return nil
  end
  pane.job = job
  -- Hidden, not wiped, when its window closes: gridpnt keeps running.
  vim.bo[buf].bufhidden = "hide"
  panes[connection] = pane
  vim.cmd.startinsert()
  return pane
end

--- Show the pane again if its window was closed.
function M.reveal(pane)
  if not pane or pane.exited or not vim.api.nvim_buf_is_valid(pane.buf) then
    return
  end
  if #vim.fn.win_findbuf(pane.buf) > 0 then
    return
  end
  show(pane.buf, "gridpnt " .. pane.connection)
  vim.cmd.startinsert()
end

--- Go to the pane's window, showing it again if it was closed. (Running a
--- statement only reveals: it must not take you away from a window you
--- can already see.)
function M.focus(pane)
  local win = vim.fn.win_findbuf(pane.buf)[1]
  if not win then
    return M.reveal(pane)
  end
  vim.api.nvim_set_current_win(win)
  vim.cmd.startinsert()
end

return M
