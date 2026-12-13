--[[
==IslandPlugin==
@id example-account
@name 账号草稿示例
@version 1.0.0
@api 1
==/IslandPlugin==
==Settings==
account = { type = "custom", default = {}, label = "账号" }
enabled = { type = "toggle", default = false, label = "启用同步" }
==/Settings==
]]

local p = island.prefs

-- 监听设置后，撤销与外部编辑都在本代刷新偏好页。
island.on("settings", function() end)
island.preferences {
  mount = function(ctx)
    -- 密钥只存于本次会话的闭包，页面快照只看是否填写；换来源后槽名仍在，须重新核对凭据。
    local key, slot
    local function close()
      key, slot = nil, nil
      ctx.session:set { editing = false }
    end
    return {
      actions = {
        edit = function()
          slot = ctx.settings.account.slot
          ctx.session:set { editing = true, name = ctx.settings.account.name or "" }
        end,
        name = function(value) ctx.session:set { name = value } end,
        -- 重建后只转投同名凭据输入。输入失败会撤销排队的保存；宿主只报告错误摘要，插件也不要记录密钥。
        secret = function(value) key = value; ctx.session:set {} end,
        clear = function() key = false; ctx.session:set {} end,
        cancel = close,
        save = function()
          -- 旧账号的密钥在撤销期内仍存在，新账号绝不能沿用该槽。
          local target = slot
          if not target then
            local i = 1
            while ctx.secrets.has("account." .. i) do i = i + 1 end
            target = "account." .. i
          end
          ctx.config.commit {
            settings = { account = { name = ctx.session.state.name, slot = target }, enabled = true },
            secrets = { [target] = key },
          }
          close()
        end,
      },
      view = function(s)
        local account = ctx.settings.account
        local item = account.name and p.entity_item {
          id = account.slot, title = account.name, on_edit = "edit",
          -- 内联动作只在当前页面有效；热更新后旧点击不能误删另一个账号。
          on_delete = function()
            ctx.config.commit {
              settings = { account = {}, enabled = false },
              remove = { title = account.name, slots = { account.slot } },
            }
            ctx.session:set {}
          end,
        }
        local list = p.collection {
          items = { item },
          empty = p.empty { icon = "+", title = "尚未添加账号", description = "凭据只保存在本机。",
            primary_action = p.action { label = "添加账号", on_click = "edit" } },
        }
        local form
        if s.editing then
          local filled = key ~= nil and key ~= false or (key == nil and slot ~= nil and ctx.secrets.has(slot))
          form = p.subview {
            title = "编辑账号", on_close = "cancel",
            children = {
              p.text { label = "名称", value = s.name, on_change = "name" },
              p.secret { label = "密钥", has_value = filled, on_change = "secret", on_clear = "clear" },
            },
            footer_actions = {
              -- 与 on_close 共用动作名，输入无效时也能取消。
              p.action { label = "取消", on_click = "cancel" },
              p.action { label = "保存并生效", style = "primary", on_click = "save",
                disabled = not s.name:find("%S") },
            },
          }
        end
        return p.page { tabs = {{ id = "account", title = "同步账号", children = { list } }}, subview = form }
      end,
    }
  end,
}
