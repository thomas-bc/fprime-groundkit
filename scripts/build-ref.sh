#!/usr/bin/env bash
# Build the Ref deployment, for the checks against flight software.
#
# Usage: build-ref.sh <fprime checkout> <work directory> [ccsds|fprime|cfdp]
# Needs fprime-util on the PATH (the fprime virtual environment). Prints nothing on
# success; the result is <work directory>/TestDeploymentsProject/build-artifacts/Linux/Ref.
#
# The checkout is copied and the copy is built; the checkout itself is not touched.
#   ccsds (default): Ref as it is, with the ComCcsds subtopology; what users run.
#   fprime: the copy is switched to the ComFprime subtopology, the second framing
#           configuration the checks run against.
#   cfdp: the copy is switched from the FileHandling subtopology (FileUplink, FileDownlink) to
#         FileHandlingCfdp (CfdpManager), wired to ComCcsds as its SDD says, on CFDP channel 0.
set -euo pipefail
fprime=$(cd "$1" && pwd)
mkdir -p "$2"
work=$(cd "$2" && pwd)
variant=${3:-ccsds}
top="$work/TestDeploymentsProject/Ref/Top"
artifacts="$work/TestDeploymentsProject/build-artifacts/Linux/Ref"

# Built already, from this revision of F Prime and for this variant: nothing to do. A checkout with changes
# that are not committed has no name for what it holds: it is built at every call and not recorded.
revision="$(git -C "$fprime" rev-parse HEAD) $variant"
changed=$(git -C "$fprime" status --porcelain)
if [ -z "$changed" ] && [ -x "$artifacts/bin/Ref" ] && [ "$(cat "$work/ref-build.rev" 2>/dev/null)" = "$revision" ]; then
    exit 0
fi

rm -rf "$work"
mkdir -p "$work"
rsync -a --exclude .git --exclude 'build-*' --exclude '*-venv' "$fprime/" "$work/"

case "$variant" in
ccsds) ;;
fprime)
    sed -i 's/ComCcsds/ComFprime/g' "$top/topology.fpp" "$top/RefTopologyDefs.hpp" "$top/RefPackets.fppi"
    # Ports that only the CCSDS subtopology has.
    sed -i '/Subtopology\.aggregatorTimeout/d; /ComFprime\.Subtopology\.bufferManagerSchedIn/d' "$top/topology.fpp"
    # The topology code names the queue port enumerations without their namespace.
    sed -i '/ComFprime\/SubtopologyTopologyDefs.hpp/a\
#include "Svc/Subtopologies/ComFprime/Ports_ComPacketQueueEnumAc.hpp"\
#include "Svc/Subtopologies/ComFprime/Ports_ComBufferQueueEnumAc.hpp"\
using namespace ComFprime;' "$top/RefTopologyDefs.hpp"
    ;;
cfdp)
    sed -i 's/FileHandling\b/FileHandlingCfdp/g' "$top/topology.fpp" "$top/RefTopologyDefs.hpp" "$top/RefPackets.fppi" "$top/RefTopology.cpp"
    # FileHandlingCfdp has no topology ports: each port of FileHandling becomes the port of the instance that
    # replaces it. Data products (dpCat) go down through the file request port of CfdpManager.
    cfdp=FileHandlingCfdp.cfdpManager
    sed -i "s/FileHandlingCfdp\.Subtopology\.fileManagerSchedIn/FileHandlingCfdp.fileManager.schedIn/
        s/FileHandlingCfdp\.Subtopology\.fileDownlinkRun/$cfdp.run1Hz/
        s/FileHandlingCfdp\.Subtopology\.fileDownlinkBufferSendOut/$cfdp.dataOut[0]/
        s/FileHandlingCfdp\.Subtopology\.fileDownlinkBufferReturn/$cfdp.dataReturnIn[0]/
        s/FileHandlingCfdp\.Subtopology\.fileUplinkBufferSendIn/$cfdp.dataIn[0]/
        s/FileHandlingCfdp\.Subtopology\.fileUplinkBufferSendOut/$cfdp.dataInReturn[0]/
        s/FileHandlingCfdp\.Subtopology\.fileDownlinkSendFile/$cfdp.fileIn/
        s/FileHandlingCfdp\.Subtopology\.fileDownlinkFileComplete/$cfdp.fileDoneOut/
        /connections ComCcsds_FileHandlingCfdp {/a\\
      $cfdp.bufferAllocate[0] -> ComCcsds.Subtopology.commsBufferGetCallee\\
      $cfdp.bufferDeallocate[0] -> ComCcsds.Subtopology.commsBufferSendIn" "$top/topology.fpp"
    # The sandboxes of the two components that are gone.
    sed -i '/FileHandlingCfdp::file\(Uplink\|Downlink\)\.configure/d' "$top/RefTopology.cpp"
    # Telemetry: the counters of CfdpManager in place of those of the two components; the channels that
    # repeat its parameters are left out of the packets.
    sed -n "s/^telemetry \(PRM_[A-Z_]*\):.*/  $cfdp.\1/p" "$work/Svc/Ccsds/CfdpManager/Telemetry.fppi" > "$work/omit"
    sed -i "s/FileHandlingCfdp\.fileUplink\.FilesReceived\$/$cfdp.ChannelTelemetry/
        /FileHandlingCfdp\.file\(Uplink\|Downlink\)\./d
        /^} omit {/r $work/omit" "$top/RefPackets.fppi"
    # Room for the PDUs of one cycle (max_outgoing_pdus_per_cycle, 64): each takes a buffer of the pool of
    # ComCcsds (50 as it is) and comes back as a message on the queue of CfdpManager (30 as it is), which
    # asserts when full. ComQueue takes them as messages on its own queue (50 as it is) and drops, counted
    # in `buffIngressDropped` and with no event, those that find it full.
    sed -i 's/\(commsFileBuffCount *= *\)30/\1130/; s/\(comQueue *= *\)50/\1200/' \
        "$work/Svc/Subtopologies/ComCcsds/ComCcsdsConfig/ComCcsdsConfig.fpp"
    sed -i 's/\(cfdpManager *= *\)30/\1200/' "$work/Svc/Subtopologies/FileHandlingCfdp/FileHandlingCfdpConfig/FileHandlingCfdpConfig.fpp"
    # `sed` says nothing of an edit that found no text to change: each one is looked for.
    edited() {
        grep -q -- "$1" "$2" && return
        echo "build-ref.sh: no \"$1\" in ${2#"$work"/} after the edits for CFDP: F Prime has changed there" >&2
        exit 1
    }
    for text in "$cfdp.run1Hz" "$cfdp.dataOut\[0\]" "$cfdp.dataReturnIn\[0\]" "$cfdp.dataIn\[0\]" \
        "$cfdp.dataInReturn\[0\]" "$cfdp.fileIn" "$cfdp.fileDoneOut" "FileHandlingCfdp.fileManager.schedIn" \
        "$cfdp.bufferAllocate\[0\] -> " "$cfdp.bufferDeallocate\[0\] -> "; do
        edited "$text" "$top/topology.fpp"
    done
    edited "$cfdp.ChannelTelemetry" "$top/RefPackets.fppi"
    edited "$cfdp.PRM_" "$top/RefPackets.fppi"
    edited "commsFileBuffCount *= *130" "$work/Svc/Subtopologies/ComCcsds/ComCcsdsConfig/ComCcsdsConfig.fpp"
    edited "comQueue *= *200" "$work/Svc/Subtopologies/ComCcsds/ComCcsdsConfig/ComCcsdsConfig.fpp"
    edited "cfdpManager *= *200" "$work/Svc/Subtopologies/FileHandlingCfdp/FileHandlingCfdpConfig/FileHandlingCfdpConfig.fpp"
    ;;
*)
    echo "build-ref.sh: the variant is ccsds, fprime or cfdp, not \"$variant\"" >&2
    exit 2
    ;;
esac

cd "$work/TestDeploymentsProject/Ref"
fprime-util generate > "$work/ref-build.log" 2>&1 || { tail -40 "$work/ref-build.log" >&2; exit 1; }
fprime-util build -j"$(nproc)" >> "$work/ref-build.log" 2>&1 || { tail -40 "$work/ref-build.log" >&2; exit 1; }
# A build that ends well without one of the two is a failure, and is not recorded as built.
for made in "$artifacts/bin/Ref" "$artifacts/dict/RefTopologyDictionary.json"; do
    [ -s "$made" ] || { echo "build-ref.sh: the build ended without $made; see $work/ref-build.log" >&2; exit 1; }
done
[ -x "$artifacts/bin/Ref" ] || { echo "build-ref.sh: $artifacts/bin/Ref is not executable" >&2; exit 1; }
[ -n "$changed" ] || echo "$revision" > "$work/ref-build.rev"
