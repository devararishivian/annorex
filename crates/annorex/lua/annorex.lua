-- Annorex for Rex: review the replies and the files of a coding agent over the full window of the agent.
--
-- `annorex rex install` writes this file beside Rex's init.lua, adds these lines to init.lua,
-- and runs `rex config reload`:
--
--   require("annorex").setup{}
--   rex.bind("cmd+shift+a", "annorex_last")
--   rex.bind("cmd+shift+f", "annorex_files")
--
-- `annorex rex install --no-init` writes only this file. Then add the lines yourself.
--
-- Options of setup{}:
--   bin           The annorex binary: a path, or a name that Rex looks up on its own PATH.
--                 Default: found as described below.
--   update_check  false: the viewer does not check GitHub for a newer release. Default: true.
--   remote_bin    The annorex binary on the host of a remote session: a path, or a name that the
--                 shell of that host looks up on its PATH. Default: "annorex".
--
-- Rex runs actions with a short PATH (/usr/bin:/bin:/usr/sbin:/sbin), not the PATH of your shell.
-- So without bin, the module uses the first of these files that exists:
--   1. the binary that ran `annorex rex install`
--   2. $CARGO_HOME/bin/annorex, else ~/.cargo/bin/annorex (cargo install)
--   3. /opt/homebrew/bin/annorex and /usr/local/bin/annorex (Homebrew)
--   4. ~/.local/bin/annorex
--
-- A session on another host: Rex for Mac runs these actions on the Mac, but the agent and its files
-- are on the host of the session. So when ctx.server names another server, the module starts annorex
-- on that host with rex.exec.session. Install annorex there too. bin and the list above do not apply.
--
-- This module only starts `annorex rex open last`, `annorex rex open files`, and `annorex rex agents`.
-- When the focused pane runs no supported agent, it asks in the command palette which agent pane to open.
-- The binary does all other work.

local M = {}

M.options = {
  bin = nil,
  update_check = true,
  remote_bin = nil,
}

local INSTALLED_BIN = nil -- set by annorex rex install

-- The options that setup{} accepts.
local KNOWN = { bin = true, update_check = true, remote_bin = true }

-- How long one annorex command can take, in seconds.
local TIMEOUT = 25

local function first_line(text)
  for line in (text or ""):gmatch("[^\n]+") do
    local trimmed = line:gsub("^%s+", ""):gsub("%s+$", "")
    if trimmed ~= "" then return trimmed end
  end
  return nil
end

local function fail(message)
  error("Annorex: " .. tostring(message), 0)
end

-- The exit code of `annorex rex open` when the target pane runs no supported agent.
local NOT_AGENT_CODE = 5

-- True when path is a file. io.open also opens a directory, so "path/." is tried too: it opens
-- only when path is a directory.
local function exists(path)
  local file = io.open(path, "r")
  if file == nil then return false end
  file:close()
  local dir = io.open(path .. "/.", "r")
  if dir ~= nil then
    dir:close()
    return false
  end
  return true
end

-- The places to look for the binary when setup{} gives no bin, in order.
local function candidates()
  local list = {}
  if INSTALLED_BIN ~= nil and INSTALLED_BIN ~= "" then list[#list + 1] = INSTALLED_BIN end
  local home = os.getenv("HOME")
  local cargo_home = os.getenv("CARGO_HOME")
  if cargo_home ~= nil and cargo_home ~= "" then
    list[#list + 1] = cargo_home .. "/bin/annorex"
  elseif home ~= nil and home ~= "" then
    list[#list + 1] = home .. "/.cargo/bin/annorex"
  end
  list[#list + 1] = "/opt/homebrew/bin/annorex"
  list[#list + 1] = "/usr/local/bin/annorex"
  if home ~= nil and home ~= "" then list[#list + 1] = home .. "/.local/bin/annorex" end
  return list
end

-- The binary to start. A bin from setup{} wins: a path must exist, a bare name goes to the PATH.
local function binary()
  local bin = M.options.bin
  if bin ~= nil and bin ~= "" then
    if bin:find("/", 1, true) and not exists(bin) then
      fail("the annorex binary " .. bin .. " from setup{} does not exist")
    end
    return bin
  end
  local tried = candidates()
  for _, path in ipairs(tried) do
    if exists(path) then return path end
  end
  fail("annorex was not found; tried: " .. table.concat(tried, ", ")
    .. '. Give the path with setup{ bin = "..." }.')
end

-- The first line of the output of a failed command. The binary starts its errors with "annorex: ".
-- fail() adds "Annorex: " again.
local function error_line(result, default)
  local line = first_line(result.stderr) or first_line(result.stdout) or default
  return (line:gsub("^annorex: ", ""))
end

-- The exit code of a shell when it does not find the program.
local NOT_FOUND_CODE = 127

-- The command line of annorex: bin, then args.
local function command(bin, args)
  local argv = { bin }
  for _, arg in ipairs(args) do argv[#argv + 1] = arg end
  return argv
end

-- Run annorex on the machine of this configuration file.
local function run_here(args)
  local result, err = rex.exec(command(binary(), args), { timeout = TIMEOUT })
  if result == nil then fail(err) end
  return result
end

-- The annorex binary on the host of a remote session.
local function remote_binary()
  local bin = M.options.remote_bin
  if bin ~= nil and bin ~= "" then return bin end
  return "annorex"
end

-- Run annorex on the host of the session, which is not this machine. rex.exec.session gives one
-- string, as a terminal shows it. The result has the fields of a rex.exec result.
local function run_on_host(args)
  if rex.exec.session == nil then
    fail("the session is on another host, and this Rex has no rex.exec.session to start annorex there. "
      .. "Update Rex.")
  end
  local bin = remote_binary()
  local result, err = rex.exec.session(command(bin, args), { timeout = TIMEOUT })
  if result == nil then fail(err) end
  if result.timed_out then
    fail(bin .. " did not answer in " .. TIMEOUT .. " s on the host of the session")
  end
  if result.code == NOT_FOUND_CODE then
    fail(bin .. " was not found on the host of the session. Install annorex there, or give the path with "
      .. 'setup{ remote_bin = "..." }.')
  end
  return { ok = result.ok, code = result.code, stdout = result.output or "", stderr = "" }
end

-- Run annorex where the agent of the session is. ctx.server is set only when another server owns
-- the session.
local function run(ctx, args)
  if ctx.server ~= nil then return run_on_host(args) end
  return run_here(args)
end

-- Run `annorex rex open VIEW` for the agent pane target.
local function run_open(ctx, view, target)
  local args = {
    "rex", "open", view,
    "--target", target,
    "--session", ctx.session_id,
  }
  if M.options.update_check == false then args[#args + 1] = "--no-update-check" end
  return run(ctx, args)
end

local function check_open(result)
  if not result.ok then fail(error_line(result, "annorex rex open failed")) end
  return nil
end

-- The agent panes of the session, from `annorex rex agents`.
local function agent_panes(ctx)
  local result = run(ctx, { "rex", "agents", "--session", ctx.session_id })
  if not result.ok then fail(error_line(result, "annorex rex agents failed")) end
  -- The list is one line of JSON. A terminal can break a long line, so join the lines again.
  local list, why = rex.json.decode((result.stdout:gsub("[\r\n]", "")))
  if type(list) ~= "table" or type(list.agents) ~= "table" then
    fail("cannot read the list of agent panes: " .. tostring(why))
  end
  return list.agents
end

-- Ask in the command palette which agent pane to open. The title gives the reason for the question.
-- Returns its block id, or nil and the reason.
-- rex.ui.pick works only in the run of an action and in the functions that it calls directly, not in
-- pcall.
local function pick_agent(agents, title)
  local items = {}
  for index, agent in ipairs(agents) do
    items[index] = {
      id = agent.block_id,
      title = agent.title,
      subtitle = agent.subtitle,
      detail = agent.detail,
      icon = "terminal",
    }
  end
  return rex.ui.pick{
    title = title,
    placeholder = "Filter agents",
    confirm = "Open",
    items = items,
  }
end

local function open_view(ctx, view)
  if ctx.block_id == nil or ctx.session_id == nil then fail("no focused pane") end
  local result = run_open(ctx, view, ctx.block_id)
  if result.code ~= NOT_AGENT_CODE then return check_open(result) end
  -- The focused pane runs no supported agent. Say so and ask which agent pane of the session to open,
  -- also when there is only one. Never go to another pane without an answer.
  local not_agent = error_line(result, "no supported agent here")
  local agents = agent_panes(ctx)
  if #agents == 0 then
    fail(not_agent .. ". No pane of this session runs Antigravity CLI, Claude Code, Codex CLI, OpenCode, Pi, or OhMyPi.")
  end
  local id, why = pick_agent(agents, "Annorex: " .. not_agent .. ". Pick an agent")
  if id == nil then
    if why == "cancelled" then return nil end
    fail(not_agent .. " (no answer from the command palette: " .. tostring(why) .. ")")
  end
  -- The viewer opens in the window of the agent pane. A failed focus does not stop the open.
  rex.session.focus_block{ block_id = id }
  return check_open(run_open(ctx, view, id))
end

local function open_last(ctx) return open_view(ctx, "last") end
local function open_files(ctx) return open_view(ctx, "files") end

function M.setup(opts)
  for key, value in pairs(opts or {}) do
    if KNOWN[key] then
      M.options[key] = value
    else
      rex.log("warn", "annorex: unknown option " .. tostring(key))
    end
  end

  rex.action{
    name = "annorex_last",
    title = "Annorex: review the last reply",
    description = "Open the last reply of the agent in the focused pane, over the full window.",
    category = "Annorex",
    keywords = "annorex review reply agent antigravity agy claude codex opencode pi omp",
    run = function(ctx) return open_last(ctx) end,
  }
  rex.action{
    name = "annorex_files",
    title = "Annorex: review files",
    description = "Open the files of the work directory of the agent in the focused pane, over the full window.",
    category = "Annorex",
    keywords = "annorex review files tree agent antigravity agy claude codex opencode pi omp",
    run = function(ctx) return open_files(ctx) end,
  }
  return M
end

return M
