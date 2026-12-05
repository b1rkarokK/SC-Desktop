package dev.scdesk.app

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class EqContractTest {
    @Test fun graphicChangesRetainTheComputersPreamp() {
        val source=EqState(true,List(10){1f},"custom",6f)
        val restored=EqState.fromJson(source.toJson())!!
        val changed=restored.copy(gains=List(10){2f})
        assertEquals(6.0,changed.toJson().getDouble("preamp"),0.0001)
        assertEquals("graphic",changed.toJson().getString("mode"))
    }
    @Test fun unsupportedParametricSettingsAreNotAppliedAsGraphicBands() {
        val source=EqState(true).toJson().put("mode","parametric")
        assertNull(EqState.fromJson(source))
    }
    @Test fun previousGraphicMessagesRemainCompatible() {
        val source=EqState(true).toJson().also{it.remove("mode");it.remove("preamp")}
        assertEquals(0f,EqState.fromJson(source)!!.preamp)
    }
}
