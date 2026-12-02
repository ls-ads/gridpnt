-- On Windows, a program that Neovim starts in a terminal window (through
-- ConPTY) inherits Neovim's standard handles, and only the ones that
-- belong to a console are swapped for the terminal's. Neovim as people use
-- it is a server started with --embed, by its own interface or by a GUI,
-- and for this reason it points its standard handles at its console
-- (CONIN$ and CONOUT$). The tests run `nvim --headless -l` instead, with
-- standard output and error going to files, so gridpnt in a pane would
-- draw into those files and leave its window empty.
--
-- use_for_terminals() does what --embed does. Only what new programs
-- inherit changes: Neovim itself keeps writing to the files, which its C
-- library opened when it started.

local M = {}

-- From the Windows headers. The STD_* numbers are -10, -11 and -12 as a
-- DWORD.
local GENERIC_READ_AND_WRITE = 0xC0000000
local FILE_SHARE_READ_AND_WRITE = 0x3
local OPEN_EXISTING = 3
local STD_INPUT_HANDLE = 0xFFFFFFF6
local STD_OUTPUT_HANDLE = 0xFFFFFFF5
local STD_ERROR_HANDLE = 0xFFFFFFF4

--- Point this Neovim's standard handles at its console, on Windows; a
--- no-op elsewhere.
function M.use_for_terminals()
  if vim.fn.has("win32") == 0 then
    return
  end
  local has_ffi, ffi = pcall(require, "ffi")
  if not has_ffi then
    error("on Windows these tests need a Neovim built with LuaJIT, to give terminal windows a console")
  end
  ffi.cdef([[
    void *CreateFileA(const char *name, uint32_t access, uint32_t share, void *security,
                      uint32_t disposition, uint32_t flags, void *template_file);
    int SetStdHandle(uint32_t which, void *handle);
    uint32_t GetLastError(void);
  ]])
  local kernel32 = ffi.C

  local function open(name)
    local handle =
      kernel32.CreateFileA(name, GENERIC_READ_AND_WRITE, FILE_SHARE_READ_AND_WRITE, nil, OPEN_EXISTING, 0, nil)
    if ffi.cast("intptr_t", handle) == -1 then
      error(("cannot open %s for terminal windows (Windows error %d)"):format(name, kernel32.GetLastError()))
    end
    return handle
  end
  local input, output = open("CONIN$"), open("CONOUT$")

  local handles = { [STD_INPUT_HANDLE] = input, [STD_OUTPUT_HANDLE] = output, [STD_ERROR_HANDLE] = output }
  for which, handle in pairs(handles) do
    if kernel32.SetStdHandle(which, handle) == 0 then
      error(("cannot set a standard handle (Windows error %d)"):format(kernel32.GetLastError()))
    end
  end
end

return M
