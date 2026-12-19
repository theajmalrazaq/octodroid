package com.octodroid.mobile.kernel

import kotlinx.serialization.Serializable

@Serializable
data class TemplateCropRequest(
    val app: String,
    val name: String,
    val x: Int,
    val y: Int,
    val w: Int,
    val h: Int,
    val percent: Boolean = true,
)

@Serializable
data class TemplateCropResponse(
    val ok: Boolean,
    val app: String = "",
    val name: String = "",
    val width: Int = 0,
    val height: Int = 0,
    val error: String? = null,
)

@Serializable
data class TemplateListResponse(
    val ok: Boolean = true,
    val templates: List<String> = emptyList(),
)

@Serializable
data class TemplateDeleteResponse(
    val ok: Boolean = true,
    val removed: Int = 0,
)

@Serializable
data class PixelResponse(
    val ok: Boolean = true,
    val color: String? = null,
)

@Serializable
data class RegionResponse(
    val ok: Boolean = true,
    val changed: Boolean,
    val key: String = "default",
)
