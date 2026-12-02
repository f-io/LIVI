// SPDX-License-Identifier: GPL-2.0-or-later

#include <linux/clk.h>
#include <linux/delay.h>
#include <linux/dma-mapping.h>
#include <linux/interrupt.h>
#include <linux/mod_devicetable.h>
#include <linux/module.h>
#include <linux/platform_device.h>
#include <linux/reset.h>
#include <media/v4l2-device.h>
#include <media/v4l2-fh.h>
#include <media/v4l2-ioctl.h>
#include <media/videobuf2-dma-contig.h>

#include "bsp_tvd.h"

#define TVD_SEL 0
#define TVD_WIDTH 720
#define TVD_RATE 27000000
#define TVD_ERRS                                                         \
	(BIT(TVD_IRQ_FIFO_C_O) | BIT(TVD_IRQ_FIFO_Y_O) |                 \
	 BIT(TVD_IRQ_FIFO_C_U) | BIT(TVD_IRQ_FIFO_Y_U) |                 \
	 BIT(TVD_IRQ_WB_ADDR_CHANGE_ERR))

static const char *const tvd_clks[] = { "bus-top", "bus", "mod", "mbus" };

struct tvd_buf {
	struct vb2_v4l2_buffer vb;
	struct list_head list;
};

struct tvd {
	struct device *dev;
	struct v4l2_device v4l2;
	struct video_device vdev;
	struct vb2_queue queue;
	struct mutex lock;
	spinlock_t slock;
	struct list_head active;
	struct clk_bulk_data clks[ARRAY_SIZE(tvd_clks)];
	struct reset_control *rst_top;
	struct reset_control *rst;
	u32 system;
	bool first;
	unsigned int sequence;
};

static u32 tvd_height(struct tvd *t)
{
	return t->system == PAL ? 576 : 480;
}

static void tvd_fill(struct tvd *t, struct v4l2_pix_format *f)
{
	f->width = TVD_WIDTH;
	f->height = tvd_height(t);
	f->pixelformat = V4L2_PIX_FMT_NV12;
	f->field = V4L2_FIELD_INTERLACED;
	f->bytesperline = TVD_WIDTH;
	f->sizeimage = TVD_WIDTH * f->height * 3 / 2;
	f->colorspace = V4L2_COLORSPACE_SMPTE170M;
}

static int tvd_power_on(struct tvd *t)
{
	int ret;

	ret = clk_set_rate(t->clks[2].clk, TVD_RATE);
	if (ret)
		return ret;
	ret = reset_control_deassert(t->rst_top);
	if (ret)
		return ret;
	ret = reset_control_deassert(t->rst);
	if (ret)
		goto top;
	ret = clk_bulk_prepare_enable(ARRAY_SIZE(t->clks), t->clks);
	if (ret)
		goto rst;
	tvd_init(TVD_SEL, CVBS_INTERFACE);
	tvd_config(TVD_SEL, CVBS_INTERFACE, t->system);
	tvd_agc_auto_config(TVD_SEL);
	tvd_cagc_config(TVD_SEL, 1);
	return 0;
rst:
	reset_control_assert(t->rst);
top:
	reset_control_assert(t->rst_top);
	return ret;
}

static void tvd_power_off(struct tvd *t)
{
	tvd_deinit(TVD_SEL, CVBS_INTERFACE);
	clk_bulk_disable_unprepare(ARRAY_SIZE(t->clks), t->clks);
	reset_control_assert(t->rst);
	reset_control_assert(t->rst_top);
}

static void tvd_detect(struct tvd *t)
{
	u32 locked, system, last = PAL;
	int i, same = 0;

	for (i = 0; i < 100 && same < 25; i++) {
		msleep(20);
		tvd_get_status(TVD_SEL, &locked, &system);
		same = locked && system == last ? same + 1 : 0;
		last = system;
	}
	if (same == 25 && last != t->system) {
		t->system = last;
		tvd_config(TVD_SEL, CVBS_INTERFACE, t->system);
	}
}

static void tvd_set_addr(struct tvd *t, struct tvd_buf *buf)
{
	dma_addr_t y = vb2_dma_contig_plane_dma_addr(&buf->vb.vb2_buf, 0);

	tvd_set_wb_addr(TVD_SEL, y, y + TVD_WIDTH * tvd_height(t));
}

static irqreturn_t tvd_isr(int irq, void *priv)
{
	struct tvd *t = priv;
	struct tvd_buf *buf;
	u32 st = 0;

	tvd_irq_status_get(TVD_SEL, TVD_IRQ_FRAME_END, &st);
	if (!st)
		return IRQ_NONE;
	tvd_dma_irq_status_get(TVD_SEL, &st);
	if (st & TVD_ERRS)
		tvd_dma_irq_status_clear_err_flag(TVD_SEL, st & TVD_ERRS);

	spin_lock(&t->slock);
	if (t->first) {
		t->first = false;
	} else if (!list_empty(&t->active) && !list_is_singular(&t->active)) {
		buf = list_first_entry(&t->active, struct tvd_buf, list);
		list_del(&buf->list);
		buf->vb.vb2_buf.timestamp = ktime_get_ns();
		buf->vb.sequence = t->sequence++;
		buf->vb.field = V4L2_FIELD_INTERLACED;
		vb2_buffer_done(&buf->vb.vb2_buf, VB2_BUF_STATE_DONE);
	} else {
		goto out;
	}
	if (!list_empty(&t->active) && !list_is_singular(&t->active))
		tvd_set_addr(t, list_next_entry(list_first_entry(&t->active,
								 struct tvd_buf, list),
						list));
out:
	spin_unlock(&t->slock);
	tvd_irq_status_clear(TVD_SEL, TVD_IRQ_FRAME_END);
	return IRQ_HANDLED;
}

static int tvd_queue_setup(struct vb2_queue *q, unsigned int *nbufs,
			   unsigned int *nplanes, unsigned int sizes[],
			   struct device *alloc[])
{
	struct tvd *t = vb2_get_drv_priv(q);
	unsigned int size = TVD_WIDTH * tvd_height(t) * 3 / 2;

	if (*nplanes)
		return sizes[0] < size ? -EINVAL : 0;
	*nplanes = 1;
	sizes[0] = size;
	return 0;
}

static int tvd_buf_prepare(struct vb2_buffer *vb)
{
	struct tvd *t = vb2_get_drv_priv(vb->vb2_queue);
	unsigned long size = TVD_WIDTH * tvd_height(t) * 3 / 2;

	if (vb2_plane_size(vb, 0) < size)
		return -EINVAL;
	vb2_set_plane_payload(vb, 0, size);
	return 0;
}

static void tvd_buf_queue(struct vb2_buffer *vb)
{
	struct tvd *t = vb2_get_drv_priv(vb->vb2_queue);
	struct tvd_buf *buf = container_of(to_vb2_v4l2_buffer(vb),
					   struct tvd_buf, vb);
	unsigned long flags;

	spin_lock_irqsave(&t->slock, flags);
	list_add_tail(&buf->list, &t->active);
	spin_unlock_irqrestore(&t->slock, flags);
}

static void tvd_return_all(struct tvd *t, enum vb2_buffer_state state)
{
	struct tvd_buf *buf, *n;
	unsigned long flags;

	spin_lock_irqsave(&t->slock, flags);
	list_for_each_entry_safe(buf, n, &t->active, list) {
		list_del(&buf->list);
		vb2_buffer_done(&buf->vb.vb2_buf, state);
	}
	spin_unlock_irqrestore(&t->slock, flags);
}

static int tvd_start_streaming(struct vb2_queue *q, unsigned int count)
{
	struct tvd *t = vb2_get_drv_priv(q);
	unsigned long flags;

	t->first = true;
	t->sequence = 0;
	tvd_config(TVD_SEL, CVBS_INTERFACE, t->system);
	tvd_set_wb_width(TVD_SEL, TVD_WIDTH);
	tvd_set_wb_width_jump(TVD_SEL, TVD_WIDTH);
	tvd_set_wb_height(TVD_SEL, tvd_height(t) / 2);
	tvd_set_wb_fmt(TVD_SEL, TVD_PL_YUV420);
	tvd_set_wb_uv_swap(TVD_SEL, 0);

	spin_lock_irqsave(&t->slock, flags);
	tvd_set_addr(t, list_first_entry(&t->active, struct tvd_buf, list));
	tvd_irq_status_clear(TVD_SEL, TVD_IRQ_FRAME_END);
	tvd_irq_enable(TVD_SEL, TVD_IRQ_FRAME_END);
	tvd_capture_on(TVD_SEL);
	spin_unlock_irqrestore(&t->slock, flags);
	return 0;
}

static void tvd_stop_streaming(struct vb2_queue *q)
{
	struct tvd *t = vb2_get_drv_priv(q);

	tvd_capture_off(TVD_SEL);
	tvd_irq_disable(TVD_SEL, TVD_IRQ_FRAME_END);
	tvd_irq_status_clear(TVD_SEL, TVD_IRQ_FRAME_END);
	tvd_return_all(t, VB2_BUF_STATE_ERROR);
}

static const struct vb2_ops tvd_qops = {
	.queue_setup = tvd_queue_setup,
	.buf_prepare = tvd_buf_prepare,
	.buf_queue = tvd_buf_queue,
	.start_streaming = tvd_start_streaming,
	.stop_streaming = tvd_stop_streaming,
};

static int tvd_querycap(struct file *file, void *fh,
			struct v4l2_capability *cap)
{
	strscpy(cap->driver, "sun20i-tvd", sizeof(cap->driver));
	strscpy(cap->card, "CVBS", sizeof(cap->card));
	return 0;
}

static int tvd_enum_fmt(struct file *file, void *fh, struct v4l2_fmtdesc *f)
{
	if (f->index)
		return -EINVAL;
	f->pixelformat = V4L2_PIX_FMT_NV12;
	return 0;
}

static int tvd_g_fmt(struct file *file, void *fh, struct v4l2_format *f)
{
	struct tvd *t = video_drvdata(file);

	tvd_fill(t, &f->fmt.pix);
	return 0;
}

static int tvd_s_fmt(struct file *file, void *fh, struct v4l2_format *f)
{
	struct tvd *t = video_drvdata(file);

	if (vb2_is_busy(&t->queue))
		return -EBUSY;
	tvd_fill(t, &f->fmt.pix);
	return 0;
}

static int tvd_enum_input(struct file *file, void *fh, struct v4l2_input *in)
{
	if (in->index)
		return -EINVAL;
	in->type = V4L2_INPUT_TYPE_CAMERA;
	strscpy(in->name, "CVBS", sizeof(in->name));
	in->status = tvd_get_lock(TVD_SEL) ? 0 : V4L2_IN_ST_NO_SIGNAL;
	return 0;
}

static int tvd_g_input(struct file *file, void *fh, unsigned int *i)
{
	*i = 0;
	return 0;
}

static int tvd_s_input(struct file *file, void *fh, unsigned int i)
{
	return i ? -EINVAL : 0;
}

static const struct v4l2_ioctl_ops tvd_ioctl_ops = {
	.vidioc_querycap = tvd_querycap,
	.vidioc_enum_fmt_vid_cap = tvd_enum_fmt,
	.vidioc_g_fmt_vid_cap = tvd_g_fmt,
	.vidioc_s_fmt_vid_cap = tvd_s_fmt,
	.vidioc_try_fmt_vid_cap = tvd_g_fmt,
	.vidioc_enum_input = tvd_enum_input,
	.vidioc_g_input = tvd_g_input,
	.vidioc_s_input = tvd_s_input,
	.vidioc_reqbufs = vb2_ioctl_reqbufs,
	.vidioc_create_bufs = vb2_ioctl_create_bufs,
	.vidioc_prepare_buf = vb2_ioctl_prepare_buf,
	.vidioc_querybuf = vb2_ioctl_querybuf,
	.vidioc_qbuf = vb2_ioctl_qbuf,
	.vidioc_dqbuf = vb2_ioctl_dqbuf,
	.vidioc_expbuf = vb2_ioctl_expbuf,
	.vidioc_streamon = vb2_ioctl_streamon,
	.vidioc_streamoff = vb2_ioctl_streamoff,
};

static int tvd_open(struct file *file)
{
	struct tvd *t = video_drvdata(file);
	int ret;

	mutex_lock(&t->lock);
	ret = v4l2_fh_open(file);
	if (!ret && v4l2_fh_is_singular_file(file)) {
		ret = tvd_power_on(t);
		if (ret)
			v4l2_fh_release(file);
		else
			tvd_detect(t);
	}
	mutex_unlock(&t->lock);
	return ret;
}

static int tvd_release(struct file *file)
{
	struct tvd *t = video_drvdata(file);
	bool last;

	mutex_lock(&t->lock);
	last = v4l2_fh_is_singular_file(file);
	_vb2_fop_release(file, NULL);
	if (last)
		tvd_power_off(t);
	mutex_unlock(&t->lock);
	return 0;
}

static const struct v4l2_file_operations tvd_fops = {
	.owner = THIS_MODULE,
	.open = tvd_open,
	.release = tvd_release,
	.unlocked_ioctl = video_ioctl2,
	.mmap = vb2_fop_mmap,
	.poll = vb2_fop_poll,
};

static int tvd_probe(struct platform_device *pdev)
{
	struct device *dev = &pdev->dev;
	void __iomem *top, *regs;
	struct vb2_queue *q;
	struct tvd *t;
	int i, irq, ret;

	t = devm_kzalloc(dev, sizeof(*t), GFP_KERNEL);
	if (!t)
		return -ENOMEM;
	t->dev = dev;
	t->system = PAL;

	top = devm_platform_ioremap_resource(pdev, 0);
	if (IS_ERR(top))
		return PTR_ERR(top);
	regs = devm_platform_ioremap_resource(pdev, 1);
	if (IS_ERR(regs))
		return PTR_ERR(regs);
	irq = platform_get_irq(pdev, 0);
	if (irq < 0)
		return irq;

	for (i = 0; i < ARRAY_SIZE(tvd_clks); i++)
		t->clks[i].id = tvd_clks[i];
	ret = devm_clk_bulk_get(dev, ARRAY_SIZE(t->clks), t->clks);
	if (ret)
		return ret;
	t->rst_top = devm_reset_control_get_exclusive(dev, "top");
	if (IS_ERR(t->rst_top))
		return PTR_ERR(t->rst_top);
	t->rst = devm_reset_control_get_exclusive(dev, "tvd");
	if (IS_ERR(t->rst))
		return PTR_ERR(t->rst);

	ret = dma_set_mask_and_coherent(dev, DMA_BIT_MASK(32));
	if (ret)
		return ret;

	tvd_top_set_reg_base((unsigned long)top);
	tvd_set_reg_base(TVD_SEL, (unsigned long)regs);

	mutex_init(&t->lock);
	spin_lock_init(&t->slock);
	INIT_LIST_HEAD(&t->active);

	ret = devm_request_irq(dev, irq, tvd_isr, 0, dev_name(dev), t);
	if (ret)
		return ret;

	ret = v4l2_device_register(dev, &t->v4l2);
	if (ret)
		return ret;

	q = &t->queue;
	q->type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
	q->io_modes = VB2_MMAP | VB2_DMABUF;
	q->drv_priv = t;
	q->buf_struct_size = sizeof(struct tvd_buf);
	q->ops = &tvd_qops;
	q->mem_ops = &vb2_dma_contig_memops;
	q->timestamp_flags = V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC;
	q->lock = &t->lock;
	q->dev = dev;
	q->min_queued_buffers = 3;
	ret = vb2_queue_init(q);
	if (ret)
		goto v4l2;

	strscpy(t->vdev.name, "sun20i-tvd", sizeof(t->vdev.name));
	t->vdev.fops = &tvd_fops;
	t->vdev.ioctl_ops = &tvd_ioctl_ops;
	t->vdev.release = video_device_release_empty;
	t->vdev.v4l2_dev = &t->v4l2;
	t->vdev.queue = q;
	t->vdev.lock = &t->lock;
	t->vdev.vfl_dir = VFL_DIR_RX;
	t->vdev.device_caps = V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_STREAMING;
	video_set_drvdata(&t->vdev, t);
	ret = video_register_device(&t->vdev, VFL_TYPE_VIDEO, -1);
	if (ret)
		goto v4l2;

	platform_set_drvdata(pdev, t);
	return 0;
v4l2:
	v4l2_device_unregister(&t->v4l2);
	return ret;
}

static void tvd_remove(struct platform_device *pdev)
{
	struct tvd *t = platform_get_drvdata(pdev);

	video_unregister_device(&t->vdev);
	v4l2_device_unregister(&t->v4l2);
}

static const struct of_device_id tvd_of_match[] = {
	{ .compatible = "allwinner,sun20i-d1-tvd" },
	{ }
};
MODULE_DEVICE_TABLE(of, tvd_of_match);

static struct platform_driver tvd_driver = {
	.probe = tvd_probe,
	.remove = tvd_remove,
	.driver = {
		.name = "sun20i-tvd",
		.of_match_table = tvd_of_match,
	},
};
module_platform_driver(tvd_driver);

MODULE_DESCRIPTION("Allwinner D1/F133 CVBS TV decoder");
MODULE_LICENSE("GPL");
