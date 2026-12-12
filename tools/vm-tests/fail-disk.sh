#!/bin/sh
# Fails a device-mapper disk from setup-dm-array.sh: every I/O to it
# returns an error from now on. Usage: fail-disk.sh ftd2
set -e
s=$(blockdev --getsz /dev/mapper/$1)
dmsetup suspend --noflush $1
echo "0 $s error" | dmsetup load $1
dmsetup resume $1
echo "failed $1"
