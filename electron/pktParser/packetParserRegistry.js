/**
 * Packet Parser Registry
 *
 * Initializes parsers and registers them with the registry.
 * This file resolves circular dependencies by separating parser registration from registry definition.
 */

// Import registry instance
const registry = require('./registryInstance');

// Import parsers
const { ETH_TYPE, parseEthernetPacket } = require('./ethernetPacketParser');
const { IP_PROTOCOL, parseIPv4Packet, parseIPv6Packet } = require('./ipPacketParser');
const { parseTcpPacket } = require('./tcpPacketParser');
const { parseUdpPacket } = require('./udpPacketParser');
const { parseArpPacket } = require('./arpPacketParser');

// Register parsers
// 数据链路层解析器
const DEFAULT_ETHERNET_TYPE = 0;
registry.registerParser('ethernet', DEFAULT_ETHERNET_TYPE, parseEthernetPacket);

// 网络层解析器
registry.registerParser('ip', ETH_TYPE.IPV4, parseIPv4Packet);
registry.registerParser('ip', ETH_TYPE.IPV6, parseIPv6Packet);
registry.registerParser('arp', ETH_TYPE.ARP, parseArpPacket);

// 传输层解析器
registry.registerParser('tcp', IP_PROTOCOL.TCP, parseTcpPacket);
registry.registerParser('udp', IP_PROTOCOL.UDP, parseUdpPacket);

// Export the configured registry
module.exports = registry;
