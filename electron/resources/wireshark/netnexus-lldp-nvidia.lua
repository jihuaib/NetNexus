-- NetNexus: NVIDIA LLDP prefix exceptions (OUI 48:B0:2D).
-- Install in Personal Lua Plugins. Wireshark owns LLDP and calls us for one
-- organizational TLV at a time, including the two-byte TLV header.

local OUI = 0x48b02d
local proto = Proto("netnexus_lldp", "NVIDIA LLDP Prefix Exceptions (NetNexus)")
local nativeLldp = Field.new("lldp")
local subtypes = { [0] = "PDU Type", [1] = "IPv4 Prefix", [2] = "IPv6 Prefix" }
local updates = { [0] = "Immediate", [1] = "Periodic" }
local stages = { [0] = "last fragment", [1] = "middle fragment", [2] = "single frame", [3] = "first fragment" }
local sizes = { [0] = 5, [1] = 11, [2] = 23 }

local f = {
    tlvType = ProtoField.uint16("netnexus_lldp.tlv_type", "TLV Type", base.DEC, {[127] = "Organization Specific"}, 0xfe00),
    length = ProtoField.uint16("netnexus_lldp.length", "TLV Length", base.DEC, nil, 0x01ff),
    oui = ProtoField.uint24("netnexus_lldp.oui", "OUI", base.HEX, {[OUI] = "NVIDIA Corporation"}),
    subtype = ProtoField.uint8("netnexus_lldp.subtype", "Subtype", base.DEC, subtypes),
    start = ProtoField.bool("netnexus_lldp.s", "S (Start)", 8, nil, 0x80),
    more = ProtoField.bool("netnexus_lldp.m", "M (More fragments)", 8, nil, 0x40),
    reserved = ProtoField.uint8("netnexus_lldp.pdu_reserved", "Reserved", base.HEX, nil, 0x30),
    pduType = ProtoField.uint8("netnexus_lldp.pdu_type", "Update type", base.DEC, updates, 0x0f),
    mask = ProtoField.uint8("netnexus_lldp.prefix_length", "Prefix length", base.DEC),
    prefixReserved = ProtoField.uint8("netnexus_lldp.prefix_reserved", "Reserved", base.HEX),
    withdraw = ProtoField.bool("netnexus_lldp.w", "W (Withdraw)", 8,
        {"Reachable (withdraw exception)", "Unreachable (add exception)"}, 0x80),
    flagReserved = ProtoField.uint8("netnexus_lldp.flag_reserved", "Reserved", base.HEX, nil, 0x7f),
    ipv4 = ProtoField.ipv4("netnexus_lldp.ipv4", "IPv4 address"),
    ipv6 = ProtoField.ipv6("netnexus_lldp.ipv6", "IPv6 address"),
    prefix = ProtoField.string("netnexus_lldp.prefix", "Network prefix"),
    count = ProtoField.uint16("netnexus_lldp.prefix_count", "Prefix TLVs in this frame", base.DEC),
    flush = ProtoField.bool("netnexus_lldp.flush", "Clear all prefix exceptions"),
}
proto.fields = f
local invalid = ProtoExpert.new("netnexus_lldp.invalid", "Invalid NVIDIA LLDP update",
    expert.group.MALFORMED, expert.severity.ERROR)
local noncanonical = ProtoExpert.new("netnexus_lldp.noncanonical", "Nonzero host bits in prefix",
    expert.group.PROTOCOL, expert.severity.WARN)
proto.experts = {invalid, noncanonical}

-- Inspect the parent LLDPDU once, independent of Ethernet/VLAN offsets and TLV order.
-- An empty *fragment*, a truncated capture or a TTL=0 shutdown is never a flush.
local function summarize(body, item, pinfo)
    local offset, count, pdus = 0, 0, 0
    local flags, ended, shutdown = nil, false, false
    while offset + 2 <= body:len() do
        local header = body(offset, 2):uint()
        local kind, length = math.floor(header / 512), header % 512
        offset = offset + 2
        if offset + length > body:len() then break end
        if kind == 0 then
            ended = length == 0
            break
        elseif kind == 3 and length == 2 then
            shutdown = body(offset, 2):uint() == 0
        elseif kind == 127 and length >= 4 and body(offset, 3):uint() == OUI then
            local subtype = body(offset + 3, 1):uint()
            if subtype == 0 and length == sizes[0] then
                local value = body(offset + 4, 1):uint()
                if updates[value % 16] then
                    flags, pdus = value, pdus + 1
                end
            elseif subtype == 1 or subtype == 2 then
                count = count + 1
            end
        end
        offset = offset + length
    end
    item:add(f.count, count):set_generated()
    local summary
    if pdus > 1 then
        item:add_proto_expert_info(invalid, "Multiple PDU Type TLVs in one LLDPDU")
        summary = "duplicate PDU type"
    elseif pdus == 0 then
        if count > 0 then item:add_proto_expert_info(invalid, "Prefix TLV without a valid PDU Type TLV") end
        summary = "missing valid PDU type"
    else
        local stage = math.floor(flags / 64)
        local flush = ended and not shutdown and count == 0 and stage == 2
        if flush then item:add(f.flush, true):set_generated() end
        summary = updates[flags % 16] .. ", " .. stages[stage] .. (flush and ", clear all" or "")
    end
    local unit = count == 1 and "prefix TLV" or "prefix TLVs"
    pinfo.cols.info:append(string.format(" | NVIDIA: %s, %d %s", summary, count, unit))
end

local function dissectPdu(tvb, item)
    local octet = tvb(6, 1)
    local flags = octet:uint()
    item:add(f.start, octet)
    item:add(f.more, octet)
    item:add(f.reserved, octet)
    local update = item:add(f.pduType, octet)
    local name = updates[flags % 16]
    if not name then
        update:add_proto_expert_info(invalid, "Unsupported PDU type, expected 0 or 1")
        return
    end
    item:append_text(string.format(": %s, S=%d M=%d (%s)", name,
        math.floor(flags / 128), math.floor(flags / 64) % 2, stages[math.floor(flags / 64)]))
end

local function cidr(address, bits)
    local bytes = address:bytes()
    local changed = false
    for i = math.floor(bits / 8), bytes:len() - 1 do
        local octet = bytes:get_index(i)
        local unit = 2 ^ (8 - math.max(0, bits - i * 8))
        local masked = octet - octet % unit
        if octet ~= masked then
            bytes:set_index(i, masked)
            changed = true
        end
    end
    local network = changed and bytes:tvb("Normalized NVIDIA prefix")() or address
    local ip = address:len() == 4 and network:ipv4() or network:ipv6()
    return tostring(ip) .. "/" .. bits, changed
end

local function dissectPrefix(tvb, item, subtype, context, private)
    local width = subtype == 1 and 4 or 16
    local mask = tvb(6, 1):uint()
    local lengthItem = item:add(f.mask, tvb(6, 1))
    item:add(f.prefixReserved, tvb(7, 1))
    local w = math.floor(tvb(8, 1):uint() / 128)
    item:add(f.withdraw, tvb(8, 1))
    item:add(f.flagReserved, tvb(8, 1))
    local address = tvb(9, width)
    item:add(subtype == 1 and f.ipv4 or f.ipv6, address)
    if mask > width * 8 then
        lengthItem:add_proto_expert_info(invalid, "Prefix length exceeds " .. (width * 8) .. " bits")
        return
    end
    local prefix, changed = cidr(address, mask)
    item:append_text(string.format(": %s, W=%d (%s)", prefix, w, w == 1 and "reachable" or "unreachable"))
    local network = item:add(f.prefix, address, prefix):set_generated()
    if changed then network:add_proto_expert_info(noncanonical, "Host bits cleared to obtain " .. prefix) end
    local key = context .. ":" .. prefix
    if private[key] and private[key] ~= tostring(w) then
        network:add_proto_expert_info(invalid, "Conflicting W flags for " .. prefix)
    end
    private[key] = tostring(w)
end

function proto.dissector(tvb, pinfo, tree)
    if tvb:len() < 6 then return 0 end
    local subtype = tvb(5, 1):uint()
    if not subtypes[subtype] then return 0 end -- Let Wireshark handle other NVIDIA extensions.
    local item = tree:add(proto, tvb(), "NVIDIA LLDP - " .. subtypes[subtype])
    item:add(f.tlvType, tvb(0, 2))
    item:add(f.length, tvb(0, 2))
    item:add(f.oui, tvb(2, 3))
    item:add(f.subtype, tvb(5, 1))

    -- Packet-local keys also work when Wireshark revisits frames in a different order.
    local parents = {nativeLldp()}
    local parent = parents[#parents]
    local context = "netnexus_lldp:" .. (parent and parent.offset or 0)
    local private = pinfo.private
    if parent and not private[context] then
        private[context] = "seen"
        summarize(parent.range, item, pinfo)
    end
    local expected = sizes[subtype]
    if tvb(0, 2):uint() % 512 ~= expected or tvb:len() ~= expected + 2 then
        item:add_proto_expert_info(invalid, subtypes[subtype] .. " TLV requires " .. expected .. " value bytes")
    elseif subtype == 0 then
        dissectPdu(tvb, item)
    else
        dissectPrefix(tvb, item, subtype, context, private)
    end
    return tvb:len()
end

DissectorTable.get("lldp.orgtlv.oui"):add(OUI, proto)
