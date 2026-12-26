-- Runs before any script. What is used later is kept in locals, as a script may replace
-- any global.
local check, made_up = ...
local pcall0, load0, setmetatable0, getmetatable0 = pcall, load, setmetatable, getmetatable
local rawget, type, error, tonumber, select = rawget, type, error, tonumber, select
local create, resume, close = coroutine.create, coroutine.resume, coroutine.close
local status = coroutine.status

-- Lua would give our own line for this, the most common mistake there is.
local function expect(t, name)
  if type(t) ~= "table" then
    error("bad argument #1 to '" .. name .. "' (table expected, got " .. type(t) .. ")", 3)
  end
end

-- They read files.
dofile, loadfile = nil, nil

-- A script that catches the error and tries again would never end, so whatever catches
-- errors passes this one on.
local function passed(...) check() return ... end
function pcall(...) return passed(pcall0(...)) end

-- Compiled code is not checked by Lua. Made up by hand, it reads and writes memory.
function load(source, name, _, ...) return passed(load0(source, name, "t", ...)) end

-- After an error of the clock Lua calls the handler with the clock switched off.
local pcall1 = pcall
local function told(handler, fine, ...)
  if fine then return true, ... end
  return false, (select(2, pcall1(handler, ...)))
end
function xpcall(f, handler, ...) return told(handler, pcall1(f, ...)) end

-- The clock is off in there as well.
function setmetatable(t, meta)
  expect(t, "setmetatable")
  if type(meta) == "table" and rawget(meta, "__gc") ~= nil then
    error("scripts cannot use __gc", 2)
  end
  return setmetatable0(t, meta)
end

-- In a coroutine that the clock has stopped it stays off, and closing one calls
-- `__close`. Marked before it runs, as we may be stopped ourselves right after.
local stopped = setmetatable0({}, {__mode = "k"})
local function back(co, ...)
  check()
  stopped[co] = nil
  return ...
end
local function again(co, ...)
  if type(co) ~= "thread" or status(co) ~= "suspended" then return resume(co, ...) end
  stopped[co] = true
  return back(co, resume(co, ...))
end
local function shut(co)
  if type(co) == "thread" and stopped[co] then error("cannot close this coroutine", 2) end
  return passed(close(co))
end
coroutine.resume, coroutine.close = again, shut
local function unwrapped(co, fine, ...)
  if fine then return ... end
  local e = ...
  if status(co) == "dead" then e = select(2, shut(co)) or e end
  error(e, type(e) == "string" and 2 or 0)
end
function coroutine.wrap(f)
  local co = create(f)
  return function(...) return unwrapped(co, again(co, ...)) end
end

-- These count in one go to whatever length they are told.
local move, insert, remove, sort = table.move, table.insert, table.remove, table.sort
local function real(t)
  if getmetatable0(t) ~= nil and made_up(t) then
    error("not for a table with __len", 3)
  end
end
function table.move(from, first, last, ...)
  local many = (tonumber(last) or 0) + 0.0 - (tonumber(first) or 0)
  if not (many < 5000000) then error("too many values to move", 2) end
  return move(from, first, last, ...)
end
function table.insert(t, ...)
  expect(t, "insert")
  real(t)
  return insert(t, ...)
end
function table.remove(t, ...)
  expect(t, "remove")
  real(t)
  return remove(t, ...)
end
function table.sort(t, ...)
  expect(t, "sort")
  real(t)
  return sort(t, ...)
end
