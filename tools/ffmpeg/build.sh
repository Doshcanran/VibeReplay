#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Урезанный ffmpeg для VibeReplay: только то, что программа вызывает.
# Результат — ffmpeg.exe и ffprobe.exe (~36 МБ каждый вместо ~230 МБ у полной
# сборки), без DLL; положите их рядом с vibereplay.exe.
#
# Сборка (MSYS2, оболочка UCRT64):
#   pacman -S --needed make nasm diffutils mingw-w64-ucrt-x86_64-{gcc,pkgconf,ffnvcodec-headers,amf-headers,libvpl,x264,x265}
#   curl -LO https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz && tar xf ffmpeg-9.1.tar.xz
#   FFSRC=$PWD/ffmpeg-9.1 bash build.sh
#   FFSRC=... bash build.sh relink   # только перелинковка, без configure
#
# Лицензия: с libx264/libx265 получившийся ffmpeg — GPL (как и сборки Gyan);
# при раздаче прикладывайте этот скрипт и ссылку на исходники ffmpeg 9.1.
set -e
cd "${FFSRC:?укажите FFSRC=путь к исходникам ffmpeg}"
[ "$1" = relink ] || make distclean >/dev/null 2>&1 || true

FILTERS=gfxcapture,ddagrab,anullsrc,sine,testsrc2,volume,highpass,afftdn,aresample,aformat,asplit,anull,anullsink,amix,hwdownload,hwmap,hwupload,format,aformat,fps,scale,pad,null,copy,trim,atrim,setpts,asetpts,buffer,buffersink,abuffer,abuffersink
ENCODERS=h264_nvenc,hevc_nvenc,h264_amf,hevc_amf,h264_qsv,hevc_qsv,libx264,libx265,aac,rawvideo,pcm_f32le,wrapped_avframe,pcm_s16le
DECODERS=h264,hevc,aac,rawvideo,wrapped_avframe,pcm_f32le,pcm_f64le,pcm_s16le,pcm_s32le,pcm_u8
# Аппаратное декодирование (nvdec, d3d11va) — для встроенного плеера: HEVC 4:4:4
# 3440×1440@60 процессором декодируется лишь ~1,5× реального времени.
# Внимание: сырой звук в configure зовётся pcm_f32le, хотя в командной строке это -f f32le.
MUXERS=segment,mpegts,mp4,mov,matroska,null,rawvideo,pcm_f32le
DEMUXERS=mpegts,mov,matroska,pcm_f32le,rawvideo
PARSERS=h264,hevc,aac
BSFS=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc,extract_extradata,null

[ "$1" = relink ] || ./configure \
  --prefix="$FFSRC/out" \
  --arch=x86_64 --target-os=mingw32 \
  --pkg-config-flags=--static \
  --extra-ldflags="-static -static-libgcc -static-libstdc++" \
  --extra-libs="-lstdc++" \
  --enable-gpl --enable-version3 \
  --enable-static --disable-shared \
  --disable-autodetect --disable-everything \
  --disable-doc --disable-network --disable-debug --disable-ffplay \
  --enable-w32threads \
  --enable-d3d11va --enable-ffnvcodec --enable-nvenc --enable-amf --enable-libvpl \
  --enable-libx264 --enable-libx265 \
  --enable-protocol=file,pipe \
  --enable-indev=lavfi \
  --enable-nvdec --enable-hwaccel=h264_nvdec,hevc_nvdec,h264_d3d11va,hevc_d3d11va,h264_d3d11va2,hevc_d3d11va2 \
  --enable-filter=$FILTERS \
  --enable-encoder=$ENCODERS \
  --enable-decoder=$DECODERS \
  --enable-muxer=$MUXERS \
  --enable-demuxer=$DEMUXERS \
  --enable-parser=$PARSERS \
  --enable-bsf=$BSFS \
  > "$FFSRC/configure.log" 2>&1 || { tail -30 "$FFSRC/configure.log"; exit 1; }

# x265.pc тянет динамическую libgcc_s — для статической сборки она лишняя
sed -i 's/ -lgcc_s//g' ffbuild/config.mak

# Планировщик ffmpeg не пускает один поток вперёд другого больше чем на
# 0,1 с и останавливает чтение «убежавшего» входа. Звук из каналов под
# нагрузкой (игра) приходит рывками, ffmpeg придерживает захват экрана, а
# gfxcapture хранит лишь 2 кадра — остальные теряются (в игре ~37 кадров/с
# вместо ~50). 1 с запаса этого не допускает; метки времени и синхронность
# не меняются, растёт только очередь (до ~1 с видео в памяти).
sed -i 's/^#define SCHEDULE_TOLERANCE (100 \* 1000)$/#define SCHEDULE_TOLERANCE (1000 * 1000)/' fftools/ffmpeg_sched.c
grep -q '^#define SCHEDULE_TOLERANCE (1000 \* 1000)$' fftools/ffmpeg_sched.c || { echo "SCHEDULE_TOLERANCE не найден — проверьте патч"; exit 1; }
grep -E '^(Enabled (filters|encoders|indevs)|External libraries|threading support)' -A4 "$FFSRC/configure.log" | head -40
make -j"$(nproc)" > "$FFSRC/make.log" 2>&1 || { tail -40 "$FFSRC/make.log"; exit 1; }
strip ffmpeg.exe ffprobe.exe
ls -la ffmpeg.exe ffprobe.exe
