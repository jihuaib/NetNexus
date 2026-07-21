const { buildFeaturePageBrowserMockScript } = require('./common');
const { bgpPageApiScript } = require('./bgp');
const { dhcpPageApiScript } = require('./dhcp');
const { ftpPageApiScript } = require('./ftp');
const { hwtacacsPageApiScript } = require('./hwtacacs');
const { nativePageApiScript } = require('./native');
const { ntpPageApiScript } = require('./ntp');
const { radiusPageApiScript } = require('./radius');
const { rpkiPageApiScript } = require('./rpki');
const { snmpPageApiScript } = require('./snmp');
const { syslogPageApiScript } = require('./syslog');
const { tftpPageApiScript } = require('./tftp');
const { toolsPageApiScript } = require('./tools');

const featurePageBrowserMockScript = buildFeaturePageBrowserMockScript([
    toolsPageApiScript,
    nativePageApiScript,
    rpkiPageApiScript,
    ftpPageApiScript,
    dhcpPageApiScript,
    snmpPageApiScript,
    ntpPageApiScript,
    radiusPageApiScript,
    hwtacacsPageApiScript,
    tftpPageApiScript,
    syslogPageApiScript,
    bgpPageApiScript
]);

module.exports = {
    featurePageBrowserMockScript
};
