// Dear ImGui platform backend for a single UHDK window. Renderer-independent.
// Call on OS main with the owning ImGui context current.
#pragma once
#include "uhdk.h"

// Reserve clipboard_tag for this backend for its entire lifetime.
bool ImGui_ImplUHDK_Init(uhdk_session *session, uhdk_request_tag clipboard_tag);
void ImGui_ImplUHDK_Shutdown();
void ImGui_ImplUHDK_ProcessEvent(const uhdk_event *event);
void ImGui_ImplUHDK_NewFrame();
