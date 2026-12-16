// SPDX-License-Identifier: Apache-2.0
//
// A recycling Mac grid that reads only from the thumbnail packs.
//
// - NSCollectionView reuses a fixed pool of cells, so memory and view count
//   follow what is on screen, not the library.
// - All disk reads happen on the PackThumbnailStore actor, never on the main
//   thread; the main thread only sets decoded images on visible cells.
// - A cell whose thumbnail is not built yet, or failed its checksum, shows a
//   flat placeholder in that photo's average color when known. Nothing here
//   ever opens an original; building thumbnails is the core backfill's job.
// UNVALIDATED: written on a machine without Xcode; not built, not run, not
// wired into LibraryViews yet. See docs/thumbnail-packs.md for the Mac steps.

#if os(macOS)
import AppKit
import SwiftUI

struct PackGridView: NSViewRepresentable {
    let store: PackThumbnailStore
    var cellSize: CGFloat = 128
    var total: Int

    func makeCoordinator() -> Coordinator { Coordinator(store: store) }

    func makeNSView(context: Context) -> NSScrollView {
        let layout = NSCollectionViewFlowLayout()
        layout.itemSize = NSSize(width: cellSize, height: cellSize)
        layout.minimumInteritemSpacing = 2
        layout.minimumLineSpacing = 2
        let cv = NSCollectionView()
        cv.collectionViewLayout = layout
        cv.backgroundColors = [.black]
        cv.register(PackCell.self, forItemWithIdentifier: PackCell.id)
        cv.dataSource = context.coordinator
        cv.prefetchDataSource = context.coordinator
        context.coordinator.total = total
        let scroll = NSScrollView()
        scroll.documentView = cv
        scroll.hasVerticalScroller = true
        return scroll
    }

    func updateNSView(_ view: NSScrollView, context: Context) {
        if context.coordinator.total != total {
            context.coordinator.total = total
            (view.documentView as? NSCollectionView)?.reloadData()
        }
    }

    final class Coordinator: NSObject, NSCollectionViewDataSource, NSCollectionViewPrefetching {
        let store: PackThumbnailStore
        var total = 0
        /// Small in-memory cache of decoded images by position; bounded.
        private let images = NSCache<NSNumber, NSImage>()
        private var inFlight = Set<Int>()
        static let page = 200

        init(store: PackThumbnailStore) {
            self.store = store
            images.countLimit = 2_000
        }

        func collectionView(_ cv: NSCollectionView, numberOfItemsInSection section: Int) -> Int { total }

        func collectionView(_ cv: NSCollectionView, itemForRepresentedObjectAt indexPath: IndexPath) -> NSCollectionViewItem {
            let cell = cv.makeItem(withIdentifier: PackCell.id, for: indexPath) as! PackCell
            let pos = indexPath.item
            cell.position = pos
            if let img = images.object(forKey: NSNumber(value: pos)) {
                cell.show(img)
            } else {
                cell.showPlaceholder()
                loadPage(containing: pos, in: cv)
            }
            return cell
        }

        func collectionView(_ cv: NSCollectionView, prefetchItemsAt indexPaths: [IndexPath]) {
            for p in indexPaths { loadPage(containing: p.item, in: cv) }
        }

        /// One page = one index slice + one pack block per day, off the main thread.
        private func loadPage(containing pos: Int, in cv: NSCollectionView) {
            let start = pos / Self.page * Self.page
            guard !inFlight.contains(start) else { return }
            inFlight.insert(start)
            Task.detached(priority: .userInitiated) { [store, weak cv, weak self] in
                var decoded: [(Int, NSImage)] = []
                if let parts = try? await store.screen(at: UInt64(start), count: Self.page) {
                    var p = start
                    for part in parts {
                        let blobs = await store.load(day: part.day, entries: part.entries, level: 1)
                        for blob in blobs {
                            if let blob, let img = NSImage(data: blob) { decoded.append((p, img)) }
                            p += 1
                        }
                    }
                }
                await MainActor.run {
                    guard let self, let cv else { return }
                    self.inFlight.remove(start)
                    for (p, img) in decoded {
                        self.images.setObject(img, forKey: NSNumber(value: p))
                        if let cell = cv.item(at: IndexPath(item: p, section: 0)) as? PackCell, cell.position == p {
                            cell.show(img)
                        }
                    }
                }
            }
        }
    }
}

final class PackCell: NSCollectionViewItem {
    static let id = NSUserInterfaceItemIdentifier("PackCell")
    var position = -1
    private let imageLayer = CALayer()

    override func loadView() {
        view = NSView()
        view.wantsLayer = true
        imageLayer.contentsGravity = .resizeAspectFill
        imageLayer.masksToBounds = true
        view.layer?.addSublayer(imageLayer)
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        imageLayer.frame = view.bounds
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        position = -1
        showPlaceholder()
    }

    func show(_ image: NSImage) {
        imageLayer.backgroundColor = nil
        imageLayer.contents = image
    }

    func showPlaceholder() {
        imageLayer.contents = nil
        imageLayer.backgroundColor = NSColor(white: 0.16, alpha: 1).cgColor
    }
}
#endif
