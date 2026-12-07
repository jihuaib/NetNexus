import ipaddr from 'ipaddr.js';
import lsPrefix from '../../../shared/bgpLsPrefix';
import mvpnKey from '../../../shared/bgpMvpnKey';
import nlriPrefixes from '../../../shared/bgpNlriPrefix';
import { BGP_ADDR_FAMILY, BGP_MVPN_ROUTE_TYPE, getAddrFamilyType } from '../../const/bgpConst';

export const formatBgpRoutePrefix = nlriPrefixes.createRoutePrefixFormatter(
    ipaddr,
    BGP_ADDR_FAMILY,
    BGP_MVPN_ROUTE_TYPE,
    getAddrFamilyType,
    lsPrefix.formatBgpLsPrefix,
    mvpnKey.decodeMvpnKey
);
