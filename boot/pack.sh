#!/bin/bash
# pack.sh KERNEL(Image.gz+dtb) RAMDISK DTBO CMDLINE OUT
set -e
mkbootimg --header_version 1 --kernel "$1" --ramdisk "$2" --recovery_dtbo "$3" \
  --base 0 --kernel_offset 0x8000 --ramdisk_offset 0x1000000 --second_offset 0 --tags_offset 0x100 --pagesize 4096 --board "" \
  --cmdline "$4" -o "$5"
avbtool add_hash_footer --image "$5" --partition_size 67108864 --partition_name recovery --algorithm NONE
