-- craftlink bridge for DaVinci Resolve (free edition or Studio).
-- Start it from Workspace > Scripts > craftlink; it keeps running until Resolve closes or
-- `craftlink resolve stop`. It opens no network port: it reads requests from, and answers in, the
-- folder below. Free Resolve 21.1 has no Python, io, require or ffi here, so only Fusion's own file
-- API is used (plain io serves as a fallback on older versions).
local DIR = [==[@@DIR@@]==]
local VERSION = "@@VERSION@@"
local MARK = "craftlink" -- custom data of the markers made here: only those are ever removed

local app = fusion or fu
local ARR = {}
local function arr(t) return setmetatable(t or {}, ARR) end
local function fail(msg) error({ msg = msg }, 0) end
local function round(x) return math.floor(x + 0.5) end

-- JSON, pure ASCII -----------------------------------------------------------------------------

local function utf16(s)
  return (s:gsub("[%z\1-\31\"\\\127-\255][\128-\191]*", function(c)
    local b = c:byte()
    if b < 128 then return string.format("\\u%04x", b) .. c:sub(2):gsub(".", "?") end
    local n = b >= 240 and 4 or b >= 224 and 3 or b >= 192 and 2 or 0
    if n == 0 or #c < n then return string.rep("?", #c) end
    local cp = b % (n == 4 and 8 or n == 3 and 16 or 32)
    for i = 2, n do cp = cp * 64 + c:byte(i) % 64 end
    local tail = string.rep("?", #c - n)
    if cp < 65536 then return string.format("\\u%04x", cp) .. tail end
    cp = cp - 65536
    return string.format("\\u%04x\\u%04x", 55296 + math.floor(cp / 1024), 56320 + cp % 1024) .. tail
  end))
end

local function json(v, depth)
  depth = depth or 0
  local t = type(v)
  if t == "boolean" then return tostring(v) end
  if t == "number" then
    if v ~= v or v == math.huge or v == -math.huge then return "null" end
    return v == math.floor(v) and math.abs(v) < 1e15 and string.format("%.0f", v) or string.format("%.14g", v)
  end
  if t == "string" then return '"' .. utf16(v) .. '"' end
  if t ~= "table" or depth > 12 then return v == nil and "null" or '"<' .. t .. '>"' end
  local out = {}
  if getmetatable(v) == ARR or #v > 0 then
    for i = 1, #v do out[i] = json(v[i], depth + 1) end
    return "[" .. table.concat(out, ",") .. "]"
  end
  for k, x in pairs(v) do
    if k ~= "__flags" then out[#out + 1] = '"' .. utf16(tostring(k)) .. '":' .. json(x, depth + 1) end
  end
  return "{" .. table.concat(out, ",") .. "}"
end

-- Files ----------------------------------------------------------------------------------------

local native = app and app.OpenFile ~= nil
local function wait(s) bmd.wait(s) end

local function read_file(name)
  local path = DIR .. "/" .. name
  if not native then
    local f = io and io.open(path, "rb")
    if not f then return nil end
    local s = f:read("*a")
    f:close()
    return s
  end
  local f = app:OpenFile(path, 1) -- 1: read
  if not f then return nil end
  local lines = {}
  while true do
    local l = f:ReadLine()
    if l == nil then break end
    lines[#lines + 1] = l
  end
  f:Close()
  return table.concat(lines, "\n")
end

local function write_file(name, text)
  local path = DIR .. "/" .. name
  for _ = 1, 40 do
    local f
    if native then f = app:OpenFile(path, 2) else f = io and io.open(path, "wb") end -- 2: write
    if f then
      if native then f:WriteLine(text); f:Flush(); f:Close() else f:write(text, "\n"); f:close() end
      return true
    end
    wait(0.025) -- craftlink may be reading it
  end
  return false
end

-- Resolve helpers ------------------------------------------------------------------------------

local R

--- Calls obj:method(...) if this version of Resolve has it; nil otherwise.
local function try(obj, method, ...)
  if obj == nil then return nil end
  local has, fn = pcall(function() return obj[method] end)
  if not has or fn == nil then return nil end
  local ok, v = pcall(fn, obj, ...)
  if ok then return v end
  return nil
end

local function setting(obj, key)
  local all = try(obj, "GetSettings")
  if type(all) == "table" and all[key] ~= nil then return all[key] end
  return try(obj, "GetSetting", key)
end

local function set_setting(obj, key, value)
  if try(obj, "SetSettings", { [key] = value }) then return true end
  return try(obj, "SetSetting", key, value) and true or false
end

--- 23.976, 29.97, 59.94… stand for a 1000/1001 rate.
local function exact(fps)
  fps = tonumber((tostring(fps or ""):match("[%d%.]+")))
  if not fps or fps <= 0 then return nil end
  local up = math.ceil(fps)
  if up ~= fps and math.abs(up * 1000 / 1001 - fps) < 0.01 then return up * 1000 / 1001 end
  return fps
end

local function project()
  local p = try(R:GetProjectManager(), "GetCurrentProject")
  if not p then fail("no project is open in Resolve") end
  return p
end

local function timeline(p)
  local t = try(p or project(), "GetCurrentTimeline")
  if not t then fail("no timeline is open in Resolve") end
  return t
end

local function tl_fps(t, p) return exact(setting(t, "timelineFrameRate")) or exact(setting(p or project(), "timelineFrameRate")) or 24 end

local function pool_prop(m, key)
  local v = try(m, "GetClipProperty", key)
  if type(v) == "table" then v = v[key] end
  return v
end

local function walk_pool(folder, path, fn)
  for _, c in ipairs(try(folder, "GetClipList") or {}) do
    if fn(c, path) then return true end
  end
  for _, f in ipairs(try(folder, "GetSubFolderList") or {}) do
    if walk_pool(f, path .. (path == "" and "" or "/") .. tostring(try(f, "GetName")), fn) then return true end
  end
end

local function same_path(a, b)
  a, b = tostring(a):gsub("\\", "/"), tostring(b):gsub("\\", "/")
  if a:match("^%a:") or a:match("^//") then a, b = a:lower(), b:lower() end
  return a == b
end

local function find_media(p, id, path)
  local found
  walk_pool(p:GetMediaPool():GetRootFolder(), "", function(c)
    if (id and try(c, "GetUniqueId") == id) or (path and same_path(pool_prop(c, "File Path"), path)) then found = c end
    return found ~= nil
  end)
  return found
end

local function each_item(t, kind, fn)
  for track = 1, tonumber(try(t, "GetTrackCount", kind)) or 0 do
    for _, it in ipairs(try(t, "GetItemListInTrack", kind, track) or {}) do
      if fn(it, track) then return end
    end
  end
end

local function find_items(t, ids)
  local left, out = {}, {}
  for _, id in ipairs(ids) do left[id] = true end
  for _, kind in ipairs({ "video", "audio" }) do
    each_item(t, kind, function(it, track)
      local id = try(it, "GetUniqueId")
      if left[id] then left[id] = nil; out[#out + 1] = { item = it, track = track, kind = kind } end
    end)
  end
  local id = next(left)
  if id then fail("clip " .. id .. " is not in the current timeline") end
  return out
end

--- Speed of a clip: Resolve's own value if it gives one, else worked out from the source range.
local function speed_of(it, dur_s, first, last, src_fps)
  local s = try(it, "GetSpeed")
  s = type(s) == "table" and tonumber(s.Percentage) or nil
  if s then return math.abs(s) / 100, s < 0, "resolve" end
  if not (first and last and src_fps) or dur_s <= 0 then return 1, false, "unknown" end
  local n = math.abs(last - first)
  local lo, hi = (n - 1) / src_fps / dur_s, (n + 2) / src_fps / dur_s -- the last frame counts or not
  local v = n / src_fps / dur_s
  if lo <= 1 and hi >= 1 then v = 1 else
    for _, step in ipairs({ 25, 10, 5, 1 }) do
      local r = round(v * 100 / step) * step / 100
      if r > 0 and lo <= r and r <= hi then v = r; break end
    end
  end
  return v, last < first, "estimated"
end

local function describe(t, it, track, kind, fps)
  local zero = tonumber(try(t, "GetStartFrame")) or 0
  local m = try(it, "GetMediaPoolItem")
  local start, dur = tonumber(try(it, "GetStart")) - zero, tonumber(try(it, "GetDuration"))
  local d = { id = try(it, "GetUniqueId"), name = try(it, "GetName"), kind = kind, track = track, start_frame = start,
    frames = dur, start = start / fps, duration = dur / fps, enabled = try(it, "GetClipEnabled"), color = try(it, "GetClipColor") }
  if d.color == "" then d.color = nil end
  local path = m and pool_prop(m, "File Path")
  if path and path ~= "" then
    local src_fps = exact(pool_prop(m, "FPS")) or fps
    local first, last = tonumber(try(it, "GetSourceStartFrame")), tonumber(try(it, "GetSourceEndFrame"))
    d.path, d.media_id, d.source_fps = path, try(m, "GetUniqueId"), src_fps
    local how
    d.speed, d.reverse, how = speed_of(it, dur / fps, first, last, src_fps)
    if how ~= "resolve" then d.speed_from = how end
    if first then
      -- Some versions count from the media's own timecode.
      local base, count = tonumber(pool_prop(m, "Start")) or 0, tonumber(pool_prop(m, "Frames")) or 0
      if base > 0 and count > 0 and math.min(first, last or first) >= base and first > count then first, last = first - base, last and last - base end
      d.source_in = (d.reverse and math.min(first, last) or first) / src_fps
    else
      d.source_in = (tonumber(try(it, "GetLeftOffset")) or 0) / fps * d.speed
    end
  end
  return d
end

local function playhead(t, fps)
  local tc = try(t, "GetCurrentTimecode")
  local h, m, s, sep, f = tostring(tc):match("^(%d+):(%d+):(%d+)([:;])(%d+)$")
  if not h then return nil end
  local base = round(fps)
  local n = ((h * 60 + m) * 60 + s) * base + f
  if sep == ";" then
    local mins, drop = h * 60 + m, round(base / 15)
    n = n - drop * (mins - math.floor(mins / 10))
  end
  return n - (tonumber(try(t, "GetStartFrame")) or 0)
end

local function timecode(n, fps, drop)
  local base = round(fps)
  if drop then
    local d = round(base / 15)
    local ten, one = base * 600 - 9 * d, base * 60 - d
    local tens, rest = math.floor(n / ten), n % ten
    n = n + 9 * d * tens + (rest > d and d * math.floor((rest - d) / one) or 0)
  end
  local s = math.floor(n / base)
  return string.format("%02d:%02d:%02d%s%02d", math.floor(s / 3600), math.floor(s / 60) % 60, s % 60, drop and ";" or ":", n % base)
end

-- Operations -----------------------------------------------------------------------------------

local ops = {}

function ops.status()
  local d = { product = try(R, "GetProductName"), version = try(R, "GetVersionString"), page = try(R, "GetCurrentPage"),
    studio = try(R, "IsStudio"), files = native and "fusion" or "io" }
  if d.studio == nil then d.studio = tostring(d.product):find("Studio") ~= nil end
  local p = try(R:GetProjectManager(), "GetCurrentProject")
  if p then
    d.project = try(p, "GetName")
    d.timelines = arr()
    for i = 1, tonumber(try(p, "GetTimelineCount")) or 0 do d.timelines[i] = try(try(p, "GetTimelineByIndex", i), "GetName") end
    local t = try(p, "GetCurrentTimeline")
    if t then d.timeline, d.fps = try(t, "GetName"), tl_fps(t, p) end
  end
  return d
end

function ops.timeline(q)
  local p = project()
  local t = timeline(p)
  local fps = tl_fps(t, p)
  local d = { name = try(t, "GetName"), id = try(t, "GetUniqueId"), fps = fps, project = try(p, "GetName"),
    width = tonumber(setting(t, "timelineResolutionWidth")) or tonumber(setting(p, "timelineResolutionWidth")),
    height = tonumber(setting(t, "timelineResolutionHeight")) or tonumber(setting(p, "timelineResolutionHeight")),
    frames = (tonumber(try(t, "GetEndFrame")) or 0) - (tonumber(try(t, "GetStartFrame")) or 0),
    playhead_frame = playhead(t, fps), tracks = {}, clips = arr(), markers = arr() }
  for _, kind in ipairs({ "video", "audio", "subtitle" }) do
    d.tracks[kind] = tonumber(try(t, "GetTrackCount", kind)) or 0
  end
  local from, to = q.from or -math.huge, q.to or math.huge
  for _, kind in ipairs(q.audio and { "video", "audio" } or { "video" }) do
    each_item(t, kind, function(it, track)
      local c = describe(t, it, track, kind, fps)
      if c.start < to and c.start + c.duration > from and (not q.track or q.track == track) then d.clips[#d.clips + 1] = c end
    end)
  end
  for frame, m in pairs(try(t, "GetMarkers") or {}) do
    if type(m) == "table" and frame / fps < to and frame / fps >= from then
      d.markers[#d.markers + 1] = { at = frame / fps, color = m.color, name = m.name, mine = m.customData == MARK or nil }
    end
  end
  table.sort(d.markers, function(a, b) return a.at < b.at end)
  return d
end

function ops.selection()
  local p = project()
  local t = timeline(p)
  local fps, out, sel = tl_fps(t, p), arr(), try(t, "GetSelectedClips")
  local how = "selected"
  if type(sel) ~= "table" or #sel == 0 then
    local cur = try(t, "GetCurrentVideoItem")
    sel, how = cur and { cur } or {}, "under the playhead"
  end
  local ids = {}
  for _, it in ipairs(sel) do ids[try(it, "GetUniqueId") or 0] = true end
  each_item(t, "video", function(it, track)
    if ids[try(it, "GetUniqueId")] then out[#out + 1] = describe(t, it, track, "video", fps) end
  end)
  return { how = how, clips = out }
end

function ops.media(q)
  local out, want, skipped = arr(), q.search and q.search:lower(), 0
  walk_pool(project():GetMediaPool():GetRootFolder(), "", function(c, bin)
    local name = tostring(try(c, "GetName"))
    if not want or (bin .. "/" .. name):lower():find(want, 1, true) then
      if #out >= (q.limit or 100) then skipped = skipped + 1 else
        out[#out + 1] = { id = try(c, "GetUniqueId"), name = name, bin = bin, path = pool_prop(c, "File Path"), type = pool_prop(c, "Type"),
          fps = exact(pool_prop(c, "FPS")), frames = tonumber(pool_prop(c, "Frames")), size = pool_prop(c, "Resolution") }
      end
    end
  end)
  return { clips = out, not_shown = skipped }
end

local function open_bin(p, path)
  local mp = p:GetMediaPool()
  local f = mp:GetRootFolder()
  for name in tostring(path):gmatch("[^/]+") do
    local nextf
    for _, s in ipairs(try(f, "GetSubFolderList") or {}) do if try(s, "GetName") == name then nextf = s end end
    nextf = nextf or try(mp, "AddSubFolder", f, name)
    if not nextf then fail("could not make the bin " .. name) end
    f = nextf
  end
  mp:SetCurrentFolder(f)
end

--- The media pool item reading `path`, imported if needed.
local function media_for(p, path, bin)
  local m = find_media(p, nil, path)
  if m then return m, false end
  if bin then open_bin(p, bin) end
  local r = try(p:GetMediaPool(), "ImportMedia", { path })
  m = type(r) == "table" and r[1]
  if not m then fail("Resolve did not import " .. path .. " (missing file, or a codec the free edition does not read)") end
  return m, true
end

function ops.import(q)
  local p, out = project(), arr()
  for i, path in ipairs(q.paths) do
    local ok, m, new = pcall(media_for, p, path, q.bin)
    out[i] = ok and { path = path, id = try(m, "GetUniqueId"), name = try(m, "GetName"), already_there = not new or nil }
      or { path = path, error = type(m) == "table" and m.msg or tostring(m) }
  end
  return { clips = out }
end

function ops.new_timeline(q)
  local p = project()
  for i = 1, tonumber(try(p, "GetTimelineCount")) or 0 do
    if try(try(p, "GetTimelineByIndex", i), "GetName") == q.name then fail("a timeline named \"" .. q.name .. "\" already exists") end
  end
  local t = try(p:GetMediaPool(), "CreateEmptyTimeline", q.name)
  if not t then fail("Resolve did not make the timeline") end
  try(p, "SetCurrentTimeline", t)
  set_setting(t, "useCustomSettings", "1")
  set_setting(t, "timelineResolutionWidth", tostring(q.width))
  set_setting(t, "timelineResolutionHeight", tostring(q.height))
  set_setting(t, "timelineFrameRate", tostring(q.fps))
  return { name = q.name, fps = tl_fps(t, p), width = tonumber(setting(t, "timelineResolutionWidth")), height = tonumber(setting(t, "timelineResolutionHeight")) }
end

function ops.open_timeline(q)
  local p = project()
  for i = 1, tonumber(try(p, "GetTimelineCount")) or 0 do
    local t = try(p, "GetTimelineByIndex", i)
    if try(t, "GetName") == q.name then return { opened = try(p, "SetCurrentTimeline", t) and true or false } end
  end
  fail("no timeline named \"" .. q.name .. "\"")
end

local last_counts = 1 -- whether AppendToTimeline counts endFrame itself; checked on each clip placed

local function append(p, t, m, first, frames, src_fps, fps, track, at, kind)
  local n = frames * src_fps / fps
  local function once()
    local r = try(p:GetMediaPool(), "AppendToTimeline", { { mediaPoolItem = m, startFrame = first, endFrame = first + round(n) - last_counts,
      mediaType = kind == "audio" and 2 or 1, trackIndex = track, recordFrame = at } })
    return type(r) == "table" and r[1] or nil
  end
  local it = once()
  if not it then return nil end
  local got = tonumber(try(it, "GetDuration"))
  if got and math.abs(got - frames) == 1 and math.abs(src_fps - fps) < 0.01 then
    local other = got < frames and 0 or 1
    if other ~= last_counts and try(t, "DeleteClips", { it }, false) then -- the clip just placed, nothing else
      last_counts = other
      it = once()
    end
  end
  return it
end

local function duration(it) return tonumber(try(it, "GetDuration")) or 0 end

--- Makes a clip last `frames` whatever it lasted, by its speed, then gives it its real speed.
--- Rippling cuts and moves what lies on the other tracks: they are locked meanwhile.
local function stretch_to(t, it, kind, track, frames, speed)
  local locked = {}
  for _, k in ipairs({ "video", "audio" }) do
    for i = 1, tonumber(try(t, "GetTrackCount", k)) or 0 do
      if not (k == kind and i == track) and not try(t, "GetIsTrackLocked", k, i) and try(t, "SetTrackLock", k, i, true) then locked[#locked + 1] = { k, i } end
    end
  end
  local percent, sign, ok = 100, speed < 0 and -1 or 1, true
  local function fit()
    for _ = 1, 4 do
      local now = duration(it)
      if not ok or now == frames or now < 1 then break end
      percent = percent * now / frames
      ok = try(it, "SetSpeed", { Percentage = sign * percent, RippleTimeline = true })
    end
  end
  fit()
  ok = ok and try(it, "SetSpeed", { Percentage = speed * 100 })
  -- Resolve cuts a clip that plays the very last frame of its file a little short, which would leave
  -- a black flash: the right length matters more than a few tenths of a percent of speed.
  percent = math.abs(speed) * 100
  fit()
  for _, l in ipairs(locked) do try(t, "SetTrackLock", l[1], l[2], false) end
  return ok
end

--- Whether a clip cannot just be placed at 100% then change speed: near the end of its file there
--- is not that much left, and a reversed clip would start from the wrong end.
local function needs_stretch(c, m, fps)
  local speed, src_fps, total = c.speed or 1, exact(pool_prop(m, "FPS")) or fps, tonumber(pool_prop(m, "Frames"))
  if speed == 1 or speed == -1 then return false end
  return speed < 0 or total ~= nil and total > 1 and ((c["in"] or 0) + c.duration * math.max(1, speed)) * src_fps > total - 2
end

--- Places one clip. `c.speed` (negative: reversed) comes after placing, as Resolve wants it.
local function place(p, t, fps, zero, c, bin, media)
  local kind = c.audio and "audio" or "video"
  local m = media or c.media_id and (find_media(p, c.media_id) or fail("media " .. c.media_id .. " is not in the media pool")) or media_for(p, c.path, bin)
  local src_fps = exact(pool_prop(m, "FPS")) or fps
  if kind == "audio" and (tostring(pool_prop(m, "Type")):lower():find("^audio") ~= nil) then src_fps = fps end
  local speed = math.abs(c.speed or 1)
  local first = round((c["in"] or 0) * src_fps)
  local total = tonumber(pool_prop(m, "Frames"))
  local frames
  if c.duration then frames = round(((c.at or 0) + c.duration) * fps) - round((c.at or 0) * fps)
  elseif total and total > first then frames = math.floor((total - first) * fps / src_fps + 0.001)
  else fail("give a duration for " .. tostring(c.path or c.media_id)) end
  if frames < 1 then fail("a clip needs at least one frame") end
  if total and total > 1 and first + frames * speed * src_fps / fps > total + math.max(1, src_fps / fps) then
    fail(string.format("the source is too short: %.2f s asked from %.2f s, %.2f s in the file", frames * speed / fps, first / src_fps, total / src_fps))
  end
  local at = c.at and round(c.at * fps) or playhead(t, fps) or 0
  local count = tonumber(try(t, "GetTrackCount", kind)) or 0
  local track = c.track or 1
  if c.track == "new" then track = count + 1 end
  while count < track do
    if not try(t, "AddTrack", kind, kind == "audio" and "stereo" or nil) then fail("could not add a track") end
    count = count + 1
  end
  if not media then
    if try(t, "GetIsTrackLocked", kind, track) then fail(kind .. " track " .. track .. " is locked") end
    for _, o in ipairs(try(t, "GetItemListInTrack", kind, track) or {}) do
      local s, e = tonumber(try(o, "GetStart")) - zero, tonumber(try(o, "GetEnd")) - zero
      if s < at + frames and e > at then
        fail(string.format("%s track %d already holds \"%s\" from %.2f to %.2f s", kind, track, tostring(try(o, "GetName")), s / fps, e / fps))
      end
    end
  end
  local stretch = c.duration and needs_stretch(c, m, fps)
  local it = append(p, t, m, first, stretch and math.max(1, math.ceil(frames * speed - 0.001)) or frames, src_fps, fps, track, zero + at, kind)
  if not it then fail("Resolve refused to place the clip") end
  local refused = arr()
  if (c.speed or 1) ~= 1 then
    local ok
    if stretch then ok = stretch_to(t, it, kind, track, frames, c.speed) else ok = try(it, "SetSpeed", { Percentage = c.speed * 100 }) end
    if not ok then refused[1] = "speed" end
  end
  local d = describe(t, it, track, kind, fps)
  if d.start_frame ~= at or d.frames ~= frames then
    d.warning = string.format("asked for frame %d, %d frames long", at, frames)
  end
  return d, it, refused
end

function ops.place(q)
  local p = project()
  local t = timeline(p)
  local fps, zero, out = tl_fps(t, p), tonumber(try(t, "GetStartFrame")) or 0, arr()
  for i, c in ipairs(q.clips) do
    local ok, r = pcall(place, p, t, fps, zero, c, q.bin)
    out[i] = ok and r or { error = type(r) == "table" and r.msg or tostring(r), path = c.path }
  end
  return { clips = out }
end

--- A whole timeline at once, under a name not taken yet. Clips come sorted by start; those to
--- stretch go first, while nothing lies after them.
function ops.build(q)
  local p, taken = project(), {}
  for i = 1, tonumber(try(p, "GetTimelineCount")) or 0 do taken[try(try(p, "GetTimelineByIndex", i), "GetName") or ""] = true end
  local name, n = q.name, 1
  while taken[name] do n = n + 1; name = q.name .. " " .. n end
  if q.bin then open_bin(p, q.bin) end
  ops.new_timeline({ name = name, width = q.width, height = q.height, fps = q.fps })
  local t = timeline(p)
  local fps, zero, problems, media, linked = tl_fps(t, p), tonumber(try(t, "GetStartFrame")) or 0, arr(), {}, {}
  local first, rest = {}, {}
  for i, c in ipairs(q.clips) do
    local ok, m = pcall(function() media[c.path] = media[c.path] or media_for(p, c.path); return media[c.path] end)
    if ok then table.insert(needs_stretch(c, m, fps) and first or rest, i) else problems[#problems + 1] = { clip = i, error = type(m) == "table" and m.msg or tostring(m) } end
  end
  for _, i in ipairs(rest) do first[#first + 1] = i end
  for _, i in ipairs(first) do
    local c = q.clips[i]
    local ok, d, it, refused = pcall(function()
      return place(p, t, fps, zero, c, nil, media[c.path])
    end)
    if ok then
      for k, v in pairs(c.properties or {}) do
        if not try(it, "SetProperties", { [k] = v }) then refused[#refused + 1] = k end
      end
      if c.enabled == false and not try(it, "SetClipEnabled", false) then refused[#refused + 1] = "disabled" end
      if #refused > 0 then problems[#problems + 1] = { clip = i, refused = refused } end
      if c.link then
        linked[c.link] = linked[c.link] or {}
        table.insert(linked[c.link], it)
      end
    else
      problems[#problems + 1] = { clip = i, error = type(d) == "table" and d.msg or tostring(d) }
    end
  end
  for _, items in pairs(linked) do if #items > 1 then try(t, "SetClipsLinked", items, true) end end
  for _, x in ipairs(q.off or {}) do try(t, "SetTrackEnable", x.kind, x.track, false) end
  return { name = name, problems = problems }
end

function ops.edit(q)
  local p = project()
  local t = timeline(p)
  local fps, out = tl_fps(t, p), arr()
  for _, f in ipairs(find_items(t, q.ids)) do
    local it, refused = f.item, arr()
    local function check(name, ok) if not ok then refused[#refused + 1] = name end end
    for k, v in pairs(q.properties or {}) do
      check(k, try(it, "SetProperties", { [k] = v }) or try(it, "SetProperty", k, v))
    end
    if q.enabled ~= nil then check("enabled", try(it, "SetClipEnabled", q.enabled)) end
    if q.color then check("color", try(it, "SetClipColor", q.color)) end
    if q.speed then check("speed (not offered by this version of Resolve: set it by hand)", try(it, "SetSpeed", { Percentage = q.speed * 100 })) end
    local d = describe(t, it, f.track, f.kind, fps)
    if #refused > 0 then d.refused = refused end
    out[#out + 1] = d
  end
  return { clips = out }
end

function ops.markers(q)
  local p = project()
  local t = timeline(p)
  local fps, added, taken = tl_fps(t, p), 0, arr()
  if q.replace then
    for _ = 1, 5000 do if not try(t, "DeleteMarkerByCustomData", MARK) then break end end
  end
  for _, m in ipairs(q.markers or {}) do
    if try(t, "AddMarker", round(m.at * fps), m.color or "Blue", m.name and m.name ~= "" and m.name or " ", m.note or "", math.max(1, round((m.duration or 0) * fps)), MARK) then
      added = added + 1
    else taken[#taken + 1] = m.at end
  end
  return { added = added, refused_at = taken }
end

function ops.seek(q)
  local p = project()
  local t = timeline(p)
  local fps = tl_fps(t, p)
  local drop = tostring(setting(t, "timelineDropFrameTimecode")) == "1"
  local page = try(R, "GetCurrentPage")
  if page ~= "edit" and page ~= "cut" and page ~= "color" then try(R, "OpenPage", "edit") end
  local n = (tonumber(try(t, "GetStartFrame")) or 0) + round(q.at * fps)
  return { moved = try(t, "SetCurrentTimecode", timecode(n, fps, drop)) and true or false, at_frame = playhead(t, fps) }
end

function ops.frame(q)
  if q.at then ops.seek(q); wait(0.15) end
  if not try(project(), "ExportCurrentFrameAsStill", q.path) then fail("this version of Resolve did not export the frame") end
  return { path = q.path }
end

function ops.replace_media(q)
  local m = find_media(project(), q.media_id)
  if not m then return { replaced = false, missing = true } end
  return { replaced = try(m, "ReplaceClip", q.path) and true or false }
end

function ops.render(q)
  local p = project()
  local t = timeline(p)
  if try(p, "IsRenderingInProgress") then fail("Resolve is already rendering") end
  try(R, "OpenPage", "deliver")
  local codec
  for _, c in ipairs(q.codecs) do
    if not codec and try(p, "SetCurrentRenderFormatAndCodec", q.format, c) then codec = c end
  end
  if not codec then
    fail("Resolve accepted none of the codecs " .. table.concat(q.codecs, ", ") .. "; it offers " .. json(try(p, "GetRenderCodecs", q.format) or {}))
  end
  local s = { SelectAllFrames = q.from == nil, TargetDir = q.dir, CustomName = q.name, ExportVideo = true, ExportAudio = true }
  if q.from then
    local fps, zero = tl_fps(t, p), tonumber(try(t, "GetStartFrame")) or 0
    s.MarkIn, s.MarkOut = zero + round(q.from * fps), zero + round(q.to * fps) - 1
  end
  if not try(p, "SetRenderSettings", s) then fail("Resolve refused the render settings") end
  -- One refused setting makes Resolve refuse them all, and free 21.1 takes no bit rate for H.264.
  try(p, "SetRenderSettings", { AudioCodec = q.audio_codec })
  local rate = try(p, "SetRenderSettings", { VideoQuality = q.kbps })
  local job = try(p, "AddRenderJob")
  if not job or job == "" then fail("Resolve did not queue the render") end
  if not try(p, "StartRendering", { job }) and not try(p, "StartRendering", job) then fail("the render is queued on the Deliver page but did not start") end
  return { job = job, codec = codec, warning = not rate and "this version of Resolve takes no bit rate from scripts: it uses the quality set on the Deliver page" or nil }
end

function ops.render_status(q)
  local s = try(project(), "GetRenderJobStatus", q.job)
  if type(s) ~= "table" then fail("unknown render job") end
  return { state = s.JobStatus, percent = s.CompletionPercentage, error = s.Error }
end

function ops.save()
  return { saved = try(R:GetProjectManager(), "SaveProject") and true or false }
end

--- Free-form Lua, for what the operations above do not cover (`craftlink mcp --allow-lua`).
function ops.lua(q)
  local lines = arr()
  local env = setmetatable({ resolve = R, print = function(...)
    local s = {}
    for i = 1, select("#", ...) do s[i] = tostring((select(i, ...))) end
    if #lines < 200 then lines[#lines + 1] = table.concat(s, "\t") end
  end }, { __index = _G })
  local fn, err = loadstring(q.code, "=lua")
  if not fn then fail(err) end
  return { result = setfenv(fn, env)(), printed = lines }
end

-- Loop -----------------------------------------------------------------------------------------

R = resolve or (Resolve and Resolve()) or bmd.scriptapp("Resolve")
assert(R, "craftlink: no resolve object; start this script from Workspace > Scripts")

local KEY = "craftlink.session"
local session = tostring(os.time()) .. "-" .. tostring(math.floor(os.clock() * 1000) % 100000)
local function owner() return not (app and app.GetData) or app:GetData(KEY) == session end
if app and app.SetData then app:SetData(KEY, session) end -- a bridge started before this one stops

local function beat(active)
  return write_file("state.json", json({ session = session, time = os.time(), active = active, bridge = VERSION, resolve = try(R, "GetVersionString") }))
end

local function load_request()
  local raw = read_file("request.lua")
  if not raw or raw == "" then return nil end
  local fn = loadstring(raw, "=request")
  if not fn then return nil end -- not fully written yet
  setfenv(fn, {}) -- a request is data: it reaches nothing
  local ok, q = pcall(fn)
  return ok and type(q) == "table" and q.id and q or nil
end

local seen = load_request()
seen = seen and seen.id
if not beat(true) then error("craftlink: cannot write in " .. DIR .. "; run `craftlink resolve install` again") end
print("craftlink bridge " .. VERSION .. " is running")

local last = os.time()
while owner() do
  local q = load_request()
  if q and q.id ~= seen then
    seen = q.id
    local reply
    if q.op == "stop" then
      write_file("reply.json", json({ id = q.id, ok = true, result = { stopped = true } }))
      break
    end
    local ok, r = pcall(function() return (ops[q.op] or fail("unknown operation " .. tostring(q.op)))(q.params or {}) end)
    if ok then reply = { id = q.id, ok = true, result = r } else reply = { id = q.id, ok = false, error = type(r) == "table" and r.msg or tostring(r) } end
    write_file("reply.json", json(reply))
  end
  if os.time() ~= last then
    last = os.time()
    if type(try(R, "GetVersionString")) ~= "string" then break end -- Resolve is closing
    beat(true)
  end
  wait(0.03)
end
if owner() then beat(false) end
