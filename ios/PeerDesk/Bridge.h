#import <AVFoundation/AVFoundation.h>
#import "PeerDeskCore.h"

NS_ASSUME_NONNULL_BEGIN
// 每次连接独占图层。解码工作线程接收首帧后才发布，主线程按代次挂载。
@interface PDStream : NSObject
@property(nonatomic, readonly) int64_t generation;
@property(nonatomic, readonly) AVSampleBufferDisplayLayer *layer;
@property(atomic, readonly) CGSize pictureSize;
@end
@interface PDVideo : NSObject
@property(atomic, strong, readonly, nullable) PDStream *stream;
@end
PDHandle * _Nullable PDConnect(PDVideo *video, NSString *directory, NSString *server,
                               NSString *code, NSString *password);
NS_ASSUME_NONNULL_END
