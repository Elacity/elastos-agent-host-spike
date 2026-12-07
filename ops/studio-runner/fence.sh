#!/bin/bash
# Egress fence for the merge-queue runner VM. Runs as root at every boot (Lima system provision); jobs have no root.
# 192.168.5.2 is Lima's gateway, its DNS server and the Studio host itself: the VM may answer connections the host
# opens (Lima's own control channel) and send DNS, nothing else. Private, tailnet and link-local ranges are refused.
set -eu
for t in iptables ip6tables; do $t -F OUTPUT; $t -A OUTPUT -o lo -j ACCEPT; $t -A OUTPUT -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT; done
iptables -A OUTPUT -d 192.168.5.2 -p udp --dport 53 -j ACCEPT
iptables -A OUTPUT -d 192.168.5.2 -p tcp --dport 53 -j ACCEPT
iptables -A OUTPUT -p udp --sport 68 --dport 67 -j ACCEPT
for n in 192.168.5.0/24 192.168.0.0/16 10.0.0.0/8 172.16.0.0/12 100.64.0.0/10 169.254.0.0/16 224.0.0.0/4 240.0.0.0/4; do iptables -A OUTPUT -d $n -j REJECT; done
# No IPv6 route exists (link-local only); new IPv6 connections are refused outright.
ip6tables -A OUTPUT -j REJECT
