#import "Bridge.h"

@interface PDVideo ()
@property(atomic, readwrite) CGSize pictureSize;
@end

@implementation PDVideo {
    AVSampleBufferVideoRenderer *_renderer;
    CMVideoFormatDescriptionRef _format;
    NSData *_sps;
    NSData *_pps;
}

- (instancetype)init {
    if ((self = [super init])) {
        _layer = [[AVSampleBufferDisplayLayer alloc] init];
        _layer.videoGravity = AVLayerVideoGravityResizeAspect;
        _renderer = _layer.sampleBufferRenderer;
    }
    return self;
}

- (void)dealloc {
    if (_format) CFRelease(_format);
}

- (BOOL)configure:(const PDPacket *)packet {
    NSData *sps = [NSData dataWithBytes:packet->sps length:packet->sps_len];
    NSData *pps = [NSData dataWithBytes:packet->pps length:packet->pps_len];
    if (_format && [sps isEqual:_sps] && [pps isEqual:_pps]) return YES;
    const uint8_t *params[] = {packet->sps, packet->pps};
    const size_t sizes[] = {packet->sps_len, packet->pps_len};
    CMVideoFormatDescriptionRef format = NULL;
    OSStatus status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault, 2, params, sizes, 4, &format);
    if (status != noErr) return NO;
    if (_format) {
        [_renderer flush];
        CFRelease(_format);
    }
    _format = format;
    _sps = sps;
    _pps = pps;
    return YES;
}

// Copy the compressed access unit. The Rust source buffer expires when the callback returns.
- (CMSampleBufferRef)makeSample:(const PDPacket *)packet CF_RETURNS_RETAINED {
    CMBlockBufferRef block = NULL;
    size_t length = packet->video_len;
    if (CMBlockBufferCreateWithMemoryBlock(NULL, NULL, length, NULL, NULL, 0,
            length, 0, &block) != noErr) return NULL;
    CMSampleBufferRef sample = NULL;
    OSStatus status = CMBlockBufferReplaceDataBytes(packet->video, block, 0, length);
    if (status == noErr) {
        CMTime pts = CMClockGetTime(CMClockGetHostTimeClock());
        CMSampleTimingInfo timing = {kCMTimeInvalid, pts, kCMTimeInvalid};
        status = CMSampleBufferCreateReady(NULL, block, _format, 1, 1, &timing, 1, &length, &sample);
    }
    CFRelease(block);
    if (status != noErr || !sample) return NULL;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample, true);
    if (!attachments || CFArrayGetCount(attachments) != 1) {
        CFRelease(sample);
        return NULL;
    }
    CFMutableDictionaryRef flags = (CFMutableDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
    CFDictionarySetValue(flags, kCMSampleAttachmentKey_DisplayImmediately, kCFBooleanTrue);
    if (!packet->key) CFDictionarySetValue(flags, kCMSampleAttachmentKey_NotSync, kCFBooleanTrue);
    return sample;
}

- (BOOL)accept:(const PDPacket *)packet {
    if (_renderer.requiresFlushToResumeDecoding || _renderer.status == AVQueuedSampleBufferRenderingStatusFailed) {
        [_renderer flush];
        if (!packet->key) return NO;
    }
    if (packet->key && ![self configure:packet]) return NO;
    if (!_format || !_renderer.readyForMoreMediaData) return NO;
    CMSampleBufferRef sample = [self makeSample:packet];
    if (!sample) return NO;
    [_renderer enqueueSampleBuffer:sample];
    CFRelease(sample);
    if (_renderer.status == AVQueuedSampleBufferRenderingStatusFailed) return NO;
    self.pictureSize = CGSizeMake(packet->width, packet->height);
    return YES;
}
@end

static bool present(uintptr_t context, const PDPacket *packet) {
    @autoreleasepool {
        PDVideo *video = (__bridge PDVideo *)(void *)context;
        return [video accept:packet];
    }
}

static void releaseVideo(uintptr_t context) {
    dispatch_async(dispatch_get_main_queue(), ^{
        (void)CFBridgingRelease((void *)context);
    });
}

PDHandle *PDConnect(PDVideo *video, NSString *directory, NSString *server,
                    NSString *code, NSString *password, NSString *relay, NSString *pin) {
    return pd_start(directory.UTF8String, server.UTF8String, code.UTF8String, password.UTF8String, relay.UTF8String, pin.UTF8String,
                    (uintptr_t)(__bridge_retained void *)video, present, releaseVideo);
}
