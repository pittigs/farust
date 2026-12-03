-- Self-written Phase 99 CI test fixture: verifies sandbox isolation and hard caps.
function OnPopulate()
    -- Dangerous standard libraries must be completely absent.
    assert(os == nil, 'os must not exist')
    assert(io == nil, 'io must not exist')
    assert(debug == nil, 'debug must not exist')
    assert(loadstring == nil, 'loadstring must not exist')
    assert(dofile == nil, 'dofile must not exist')
    assert(loadfile == nil, 'loadfile must not exist')
    -- Path traversal must be rejected cleanly (returns empty module + records unsupported import).
    local escaped = import('../../etc/passwd')
    assert(type(escaped) == 'table', 'rejected import returns stub table')
end

function OnStart()
    ForkThread(function()
        -- Infinite loop must hit the per-tick instruction budget and disable the script cleanly.
        local x = 0
        while true do
            x = x + 1
        end
    end)
end
