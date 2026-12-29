#import <AVFoundation/AVFoundation.h>
#import "PeerDeskCore.h"

NS_ASSUME_NONNULL_BEGIN
// Construct on the main thread. Only the renderer consumes samples on the decode worker.
@interface PDVideo : NSObject
@property(nonatomic, readonly) AVSampleBufferDisplayLayer *layer;
@property(atomic, readonly) CGSize pictureSize;
@end
PDHandle * _Nullable PDConnect(PDVideo *video, NSString *directory, NSString *server,
                               NSString *code, NSString *password, NSString *relay, NSString *pin);
NS_ASSUME_NONNULL_END
